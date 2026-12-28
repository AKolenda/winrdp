//! Bounded input delivery without losing key or button releases under backpressure.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ironrdp::client::rdp::{RdpInputEvent, RdpInputSender};
use ironrdp::input::{Database, MouseButton, MousePosition, Operation, Scancode, WheelRotations};
use ironrdp_daemon::daemon::Daemon;
use smallvec::SmallVec;
use winit::event::MouseScrollDelta;

/// A Windows wheel notch is 120 units. Keep fractional trackpad input and
/// split a fast fling into legal signed nine-bit rotations. Limit one OS
/// event to 32 notches per axis so it always fits in a single input batch.
fn scroll(remainder: &mut [f64; 2], delta: MouseScrollDelta) -> SmallVec<[Operation; 2]> {
    // Winit describes content motion. A positive horizontal value reveals
    // content on the left, while Windows uses positive wheel units for right.
    let motion = match delta {
        MouseScrollDelta::LineDelta(x, y) => [-f64::from(x) * 120.0, f64::from(y) * 120.0],
        MouseScrollDelta::PixelDelta(position) => [-position.x, position.y],
    };
    let mut operations = SmallVec::new();
    for (axis, movement) in motion.into_iter().enumerate() {
        if !movement.is_finite() {
            continue;
        }
        let total = remainder[axis] + movement;
        remainder[axis] = total.fract();
        #[expect(clippy::as_conversions, reason = "bounded to 32 notches")]
        let mut units = total.clamp(-3840.0, 3840.0) as i16;
        while units != 0 {
            let rotation_units = units.clamp(-240, 240);
            operations.push(Operation::WheelRotations(WheelRotations {
                is_vertical: axis == 1,
                rotation_units,
            }));
            units -= rotation_units;
        }
    }
    operations
}

pub(crate) enum InputTarget {
    Direct(RdpInputSender),
    Rpc(Arc<Daemon>),
}

/// The database reflects accepted input only. Pending operations retain ordering;
/// adjacent pointer motion can be replaced by the newest position.
pub(crate) struct InputQueue {
    database: Database,
    pending: VecDeque<Operation>,
    deferred_modifier: Option<Scancode>,
    retry_at: Option<Instant>,
    next_motion: Option<Instant>,
    next_wheel: Option<Instant>,
    scroll_remainder: [f64; 2],
}

impl Default for InputQueue {
    fn default() -> Self {
        Self {
            database: Database::new(),
            pending: VecDeque::new(),
            deferred_modifier: None,
            retry_at: None,
            next_motion: None,
            next_wheel: None,
            scroll_remainder: [0.0; 2],
        }
    }
}

impl InputQueue {
    // More than the 512 scan codes and five buttons that release_all may queue.
    const LIMIT: usize = 1024;
    const RETRY: Duration = Duration::from_millis(4);
    const MOTION_INTERVAL: Duration = Duration::from_millis(4);
    // Pause and repeated non-BMP input can each emit four wire events.
    const BATCH: usize = ironrdp::pdu::input::fast_path::FastPathInput::MAX_EVENTS / 4;

    pub fn deadline(&self) -> Option<Instant> {
        self.retry_at
    }

    /// Keep high-rate mice from filling the shared input channel with stale
    /// positions. The first move after idle and all drag samples go straight
    /// through. Keys, buttons and wheels also flush any pending move.
    pub fn move_pointer(&mut self, target: &InputTarget, position: MousePosition, now: Instant) {
        self.enqueue([Operation::MouseMove(position)]);
        if self.database.mouse_buttons_state().not_any()
            && let Some(deadline) = self.next_motion.filter(|time| *time > now)
        {
            self.retry_at.get_or_insert(deadline);
            return;
        }
        self.flush_at(target, now);
    }

    pub fn dragging(&self) -> bool {
        self.database.mouse_buttons_state().any()
            || self
                .pending
                .iter()
                .any(|op| matches!(op, Operation::MouseButtonPressed(_)))
    }

    /// A blocked channel may still have both modifier edges in the queue.
    /// The most recent edge takes precedence over the last transmitted state.
    fn held(&self, key: Scancode) -> bool {
        self.pending
            .iter()
            .rev()
            .find_map(|op| match op {
                Operation::KeyPressed(k) if *k == key => Some(true),
                Operation::KeyReleased(k) if *k == key => Some(false),
                _ => None,
            })
            .unwrap_or_else(|| self.database.is_key_pressed(key))
    }

    /// A compositor can consume Tab and move focus after passing us only Alt.
    /// Wait for the rest of a chord before sending an isolated Alt or Windows
    /// key. A normal tap sends both edges together on release. AltGr remains
    /// immediate so it can participate in international text entry.
    pub fn press_key(&mut self, target: &InputTarget, key: Scancode, repeat: bool) {
        const END: Scancode = Scancode::from_u8(true, 0x4f);
        const DELETE: Scancode = Scancode::from_u8(true, 0x53);
        if repeat {
            if self.deferred_modifier != Some(key) {
                self.send(target, [Operation::KeyRepeated(key)]);
            }
        } else if key == END
            && self.held(Scancode::from_u8(false, 0x38))
            && !self.held(Scancode::from_u8(true, 0x38))
            && (self.held(Scancode::from_u8(false, 0x1d)) || self.held(Scancode::from_u8(true, 0x1d)))
            && !self.held(DELETE)
            && !self.held(END)
        {
            // Ctrl+Alt+End opens Windows Security. Send a single Delete tap
            // while both modifiers are held. The database ignores repeats
            // and the eventual release for an End key it never pressed.
            self.send(target, [Operation::KeyPressed(DELETE), Operation::KeyReleased(DELETE)]);
        } else if matches!(key.as_u8(), (false, 0x38) | (true, 0x5b | 0x5c))
            && self.deferred_modifier.is_none()
            && self.database.keyboard_state().not_any()
            && self.database.mouse_buttons_state().not_any()
            && self.pending.is_empty()
        {
            self.deferred_modifier = Some(key);
        } else {
            self.send(target, [Operation::KeyPressed(key)]);
        }
    }

    pub fn commit_text(&mut self, target: &InputTarget, text: &str) {
        let mut chars = text.chars().filter(|c| *c != '\0').peekable();
        while chars.peek().is_some() {
            self.send(target, chars.by_ref().take(Self::BATCH).map(Operation::UnicodeText));
        }
    }

    pub fn wheel(&mut self, target: &InputTarget, position: MousePosition, delta: MouseScrollDelta) {
        self.wheel_at(target, position, delta, Instant::now());
    }

    /// Deliver the first wheel event immediately. Pack subsequent events
    /// into at most four milliseconds of work, flushing before input edges.
    fn wheel_at(&mut self, target: &InputTarget, position: MousePosition, delta: MouseScrollDelta, now: Instant) {
        let operations = scroll(&mut self.scroll_remainder, delta);
        if operations.is_empty() {
            return;
        }
        let modifier = self.deferred_modifier.take().map(Operation::KeyPressed);
        let last_motion = self
            .pending
            .iter()
            .rev()
            .find(|op| !matches!(op, Operation::WheelRotations(_)));
        let moved = !matches!(last_motion, Some(Operation::MouseMove(previous)) if *previous == position);
        // Keep one enqueue boundary so overflow cannot replay a wheel at a stale position.
        self.enqueue(
            modifier
                .into_iter()
                .chain(moved.then_some(Operation::MouseMove(position)))
                .chain(operations),
        );
        if let Some(deadline) = self.next_wheel.filter(|time| *time > now) {
            self.retry_at = Some(self.retry_at.map_or(deadline, |current| current.min(deadline)));
        } else {
            self.flush_at(target, now);
        }
    }

    pub fn send(&mut self, target: &InputTarget, operations: impl IntoIterator<Item = Operation>) {
        let modifier = self.deferred_modifier.take().map(Operation::KeyPressed);
        self.enqueue(modifier.into_iter().chain(operations));
        self.flush(target);
    }

    fn enqueue(&mut self, operations: impl IntoIterator<Item = Operation>) {
        for operation in operations {
            if matches!(operation, Operation::MouseMove(_))
                && let Some(last @ Operation::MouseMove(_)) = self.pending.back_mut()
            {
                *last = operation;
                continue;
            }
            // Retain direction changes, axis ordering and every click/key boundary.
            if let Operation::WheelRotations(wheel) = &operation
                && let Some(Operation::WheelRotations(previous)) = self.pending.back_mut()
                && wheel.is_vertical == previous.is_vertical
                && wheel.rotation_units.signum() == previous.rotation_units.signum()
                && let Some(sum) = previous.rotation_units.checked_add(wheel.rotation_units)
                && (-240..=240).contains(&sum)
            {
                previous.rotation_units = sum;
                continue;
            }
            if self.pending.len() == Self::LIMIT {
                // A stalled connection must not grow memory indefinitely. Abandon
                // unsent input and release every accepted hold before continuing.
                tracing::warn!("Session input queue saturated; releasing held inputs");
                self.queue_releases();
                break;
            }
            self.pending.push_back(operation);
        }
    }

    fn queue_releases(&mut self) {
        self.pending.clear();
        self.deferred_modifier = None;
        self.next_motion = None;
        self.next_wheel = None;
        self.scroll_remainder = [0.0; 2];
        self.pending.extend(
            self.database
                .keyboard_state()
                .iter_ones()
                .map(|index| Operation::KeyReleased(Scancode::from_u8(index >= 256, (index % 256) as u8))),
        );
        self.pending.extend(
            self.database
                .mouse_buttons_state()
                .iter_ones()
                .filter_map(MouseButton::from_idx)
                .map(Operation::MouseButtonReleased),
        );
    }

    pub fn release_all(&mut self, target: &InputTarget) {
        self.queue_releases();
        self.flush(target);
    }

    /// Release what the computer may still hold after an interrupted connection. A key
    /// released while the connection was silent counts as released here, but the event was
    /// lost, and a stuck modifier would change every key that follows. A lone release of
    /// the right or an extra button has its own effect on Windows, such as a context menu
    /// or going back, so these are released only while held.
    pub fn release_interrupted(&mut self, target: &InputTarget) {
        const MODIFIERS: [(bool, u8); 8] = [
            (false, 0x1d),
            (true, 0x1d),
            (false, 0x2a),
            (false, 0x36),
            (false, 0x38),
            (true, 0x38),
            (true, 0x5b),
            (true, 0x5c),
        ];
        // The database drops a release of something it does not hold. Its events are not
        // sent, because these holds only exist here.
        let _ = self.database.apply(
            MODIFIERS
                .map(|(extended, code)| Operation::KeyPressed(Scancode::from_u8(extended, code)))
                .into_iter()
                .chain([MouseButton::Left, MouseButton::Middle].map(Operation::MouseButtonPressed)),
        );
        self.release_all(target);
    }

    pub fn release_buttons(&mut self, target: &InputTarget) {
        self.next_motion = None;
        self.next_wheel = None;
        self.scroll_remainder = [0.0; 2];
        // Unsent presses and motion are dropped. Queued releases keep their place, so a
        // repeated capture cannot move one behind keys pressed after it.
        self.pending.retain(|operation| {
            !matches!(
                operation,
                Operation::MouseMove(_) | Operation::MouseButtonPressed(_) | Operation::WheelRotations(_)
            )
        });
        let queued = |button: MouseButton| {
            self.pending
                .iter()
                .any(|operation| matches!(operation, Operation::MouseButtonReleased(other) if *other == button))
        };
        let releases = self
            .database
            .mouse_buttons_state()
            .iter_ones()
            .filter_map(MouseButton::from_idx)
            .filter(|button| !queued(*button))
            .map(Operation::MouseButtonReleased)
            .collect::<Vec<_>>();
        // Other button releases follow queued keys, so Windows sees them in the order they happened.
        if self.pending.len() + releases.len() > Self::LIMIT {
            self.queue_releases();
        } else {
            self.pending.extend(releases);
        }
        self.flush(target);
    }

    pub fn flush(&mut self, target: &InputTarget) {
        self.flush_at(target, Instant::now());
    }

    fn flush_at(&mut self, target: &InputTarget, now: Instant) {
        self.retry_at = None;
        while let Some(operation) = self.pending.front() {
            if matches!(operation, Operation::MouseMove(_)) {
                self.next_motion = Some(now + Self::MOTION_INTERVAL);
            }
            match target {
                InputTarget::Direct(sender) => {
                    let permit = match sender.try_reserve() {
                        Ok(permit) => permit,
                        Err(tokio::sync::mpsc::error::TrySendError::Full(())) => {
                            self.retry_at = Some(now + Self::RETRY);
                            return;
                        }
                        Err(tokio::sync::mpsc::error::TrySendError::Closed(())) => {
                            self.pending.clear();
                            self.database = Database::new();
                            return;
                        }
                    };
                    // One message carries a bounded batch, well under the 255 events
                    // a fast-path input PDU can hold.
                    let batch = self.pending.len().min(Self::BATCH);
                    if self
                        .pending
                        .iter()
                        .take(batch)
                        .any(|op| matches!(op, Operation::WheelRotations(_)))
                    {
                        self.next_wheel = Some(now + Self::MOTION_INTERVAL);
                    }
                    let events = self.database.apply(self.pending.drain(..batch));
                    if !events.is_empty() {
                        permit.send(RdpInputEvent::FastPath(events));
                    }
                    continue;
                }
                InputTarget::Rpc(daemon) => {
                    if !daemon.input_operations([operation.clone()]).is_ok() {
                        // The RPC API does not distinguish full and closed queues or
                        // expose a session identity. Preserve one-shot delivery rather
                        // than replaying old input into a later session.
                        self.pending.clear();
                        self.database = Database::new();
                        return;
                    }
                    if matches!(operation, Operation::WheelRotations(_)) {
                        self.next_wheel = Some(now + Self::MOTION_INTERVAL);
                    }
                    // The daemon owns its own database; mirror accepted holds so
                    // local focus changes and overlays can release them as well.
                    let _ = self.database.apply([operation.clone()]);
                }
            }
            let _ = self.pending.pop_front();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reconnected_computer_is_told_to_release_what_was_let_go_in_silence() {
        use ironrdp::pdu::input::fast_path::{FastPathInputEvent, KeyboardFlags};
        use ironrdp::pdu::input::mouse::PointerFlags;

        let (sender, mut receiver) = RdpInputSender::channel(8);
        let target = InputTarget::Direct(sender);
        let mut input = InputQueue::default();
        let control = Scancode::from_u8(false, 0x1d);
        let letter = Scancode::from_u8(false, 0x1e);
        input.send(&target, [Operation::KeyPressed(control), Operation::KeyPressed(letter)]);
        input.send(&target, [Operation::MouseButtonPressed(MouseButton::Right)]);
        input.send(&target, [Operation::KeyReleased(control)]);
        let mut sent = || {
            let mut events = Vec::new();
            while let Ok(RdpInputEvent::FastPath(batch)) = receiver.try_recv() {
                events.extend(batch);
            }
            events
        };
        assert!(!sent().is_empty());

        input.release_interrupted(&target);
        let events = sent();
        assert!(events.contains(&FastPathInputEvent::KeyboardEvent(KeyboardFlags::RELEASE, 0x1d)));
        assert!(events.contains(&FastPathInputEvent::KeyboardEvent(KeyboardFlags::RELEASE, 0x1e)));
        let buttons = |flags: PointerFlags| {
            events
                .iter()
                .any(|event| matches!(event, FastPathInputEvent::MouseEvent(mouse) if mouse.flags == flags))
        };
        assert!(buttons(PointerFlags::LEFT_BUTTON));
        assert!(buttons(PointerFlags::RIGHT_BUTTON), "it was still held");
        assert!(events.iter().all(|event| match event {
            FastPathInputEvent::KeyboardEvent(flags, _) => flags.contains(KeyboardFlags::RELEASE),
            FastPathInputEvent::MouseEvent(mouse) => !mouse.flags.contains(PointerFlags::DOWN),
            _ => true,
        }));

        // The right button and the letter are no longer held, so only modifiers and harmless buttons remain.
        input.release_interrupted(&target);
        assert_eq!(sent().len(), 10);
    }

    #[test]
    fn motion_is_immediate_after_idle_and_bursts_keep_the_latest_position() {
        let (sender, mut receiver) = RdpInputSender::channel(128);
        let target = InputTarget::Direct(sender);
        let mut input = InputQueue::default();
        let now = Instant::now();
        for x in 1..=1000 {
            input.move_pointer(&target, MousePosition { x, y: 1 }, now);
        }
        assert!(receiver.try_recv().is_ok());
        assert!(receiver.try_recv().is_err());
        assert_eq!(input.database.mouse_position().x, 1);
        assert_eq!(input.pending.len(), 1);
        let due = input.deadline().expect("final position needs a wakeup");
        assert!(due <= now + Duration::from_millis(4));
        input.flush_at(&target, due);
        assert_eq!(input.database.mouse_position().x, 1000);
        assert!(receiver.try_recv().is_ok());
        assert!(input.deadline().is_none());
    }

    #[test]
    fn a_click_or_key_flushes_the_last_motion_immediately_and_a_drag_keeps_its_path() {
        let (sender, mut receiver) = RdpInputSender::channel(8);
        let target = InputTarget::Direct(sender);
        let mut input = InputQueue::default();
        let now = Instant::now();
        let point = |x| MousePosition { x, y: 1 };
        input.move_pointer(&target, point(1), now);
        input.move_pointer(&target, point(2), now);
        input.send(&target, [Operation::MouseButtonPressed(MouseButton::Left)]);
        let _ = receiver.try_recv().expect("first position");
        assert!(matches!(receiver.try_recv(), Ok(RdpInputEvent::FastPath(events)) if events.len() == 2));
        assert_eq!(input.database.mouse_position(), point(2));
        assert!(input.deadline().is_none());
        for x in 3..=6 {
            input.move_pointer(&target, point(x), now);
            assert!(receiver.try_recv().is_ok());
            assert_eq!(input.database.mouse_position(), point(x));
        }
    }

    #[test]
    fn trackpad_scroll_preserves_fractional_and_large_movements_on_both_axes() {
        let mut remainder = [0.0; 2];
        let delta = || MouseScrollDelta::PixelDelta(winit::dpi::PhysicalPosition::new(0.25, -0.5));
        assert!(scroll(&mut remainder, delta()).is_empty());
        let mut rotations = [0_i32; 2];
        for delta in [delta(), delta(), delta(), MouseScrollDelta::LineDelta(4.0, -3.0)] {
            for operation in scroll(&mut remainder, delta) {
                let Operation::WheelRotations(wheel) = operation else {
                    unreachable!();
                };
                assert!((-256..=255).contains(&wheel.rotation_units));
                rotations[usize::from(wheel.is_vertical)] += i32::from(wheel.rotation_units);
            }
        }
        assert_eq!(rotations, [-481, -362]);
        assert_eq!(remainder, [0.0; 2]);
    }

    #[test]
    fn wheel_bursts_coalesce_without_losing_direction_position_or_click_order() {
        let (sender, mut rx) = RdpInputSender::channel(16);
        let target = InputTarget::Direct(sender);
        let mut input = InputQueue::default();
        let now = Instant::now();
        let point = MousePosition { x: 10, y: 20 };
        let wheel = |units| MouseScrollDelta::PixelDelta(winit::dpi::PhysicalPosition::new(0.0, units));
        input.wheel_at(&target, point, wheel(1.0), now);
        assert!(rx.try_recv().is_ok());
        for _ in 0..100 {
            input.wheel_at(&target, point, wheel(2.0), now);
        }
        input.wheel_at(&target, point, wheel(-10.0), now);
        let moved = MousePosition { x: 11, y: 20 };
        input.wheel_at(&target, moved, wheel(-20.0), now);
        assert_eq!(input.deadline(), Some(now + InputQueue::MOTION_INTERVAL));
        assert!(rx.try_recv().is_err());
        let deltas: Vec<_> = input
            .pending
            .iter()
            .filter_map(|op| match op {
                Operation::WheelRotations(wheel) => Some(wheel.rotation_units),
                _ => None,
            })
            .collect();
        assert_eq!(deltas, [200, -10, -20]);
        input.send(&target, [Operation::MouseButtonPressed(MouseButton::Left)]);
        assert!(matches!(rx.try_recv(), Ok(RdpInputEvent::FastPath(events)) if events.len() == 5));
        assert_eq!(input.database.mouse_position(), moved);
        assert!(input.dragging());
        assert!(input.deadline().is_none());
        input.send(&target, [Operation::MouseButtonReleased(MouseButton::Left)]);
        assert!(!input.dragging());
    }

    #[test]
    fn focus_loss_cancels_local_shortcuts_but_remote_alt_chords_and_windows_taps_are_ordered() {
        use ironrdp::pdu::input::fast_path::{FastPathInputEvent::KeyboardEvent, KeyboardFlags as F};
        let (sender, mut receiver) = RdpInputSender::channel(8);
        let target = InputTarget::Direct(sender);
        let mut input = InputQueue::default();
        let alt = Scancode::from_u8(false, 0x38);
        let win = Scancode::from_u8(true, 0x5b);
        for key in [alt, win] {
            input.press_key(&target, key, false);
            input.press_key(&target, key, true);
            input.release_all(&target);
            input.send(&target, [Operation::KeyReleased(key)]);
            assert!(receiver.try_recv().is_err());
        }
        input.press_key(&target, win, false);
        input.send(&target, [Operation::KeyReleased(win)]);
        let RdpInputEvent::FastPath(events) = receiver.try_recv().expect("one keyboard message") else {
            unreachable!("expected a keyboard event")
        };
        assert_eq!(
            events.as_slice(),
            &[
                KeyboardEvent(F::EXTENDED, 0x5b),
                KeyboardEvent(F::EXTENDED | F::RELEASE, 0x5b)
            ]
        );
        input.press_key(&target, alt, false);
        input.press_key(&target, Scancode::from_u8(false, 0x19), false);
        let RdpInputEvent::FastPath(events) = receiver.try_recv().expect("one keyboard message") else {
            unreachable!("expected a keyboard event")
        };
        assert_eq!(
            events.as_slice(),
            &[KeyboardEvent(F::empty(), 0x38), KeyboardEvent(F::empty(), 0x19)]
        );
    }

    #[test]
    fn ctrl_alt_end_sends_one_delete_tap_even_with_a_full_input_channel() {
        use ironrdp::pdu::input::fast_path::{FastPathInputEvent::KeyboardEvent, KeyboardFlags as F};
        let (sender, mut receiver) = RdpInputSender::channel(1);
        let target = InputTarget::Direct(sender);
        let mut input = InputQueue::default();
        let ctrl = Scancode::from_u8(true, 0x1d);
        let alt = Scancode::from_u8(false, 0x38);
        let end = Scancode::from_u8(true, 0x4f);
        input.press_key(&target, ctrl, false);
        input.press_key(&target, alt, false);
        input.press_key(&target, end, false);
        input.press_key(&target, end, true);
        input.send(&target, [ctrl, alt, end].map(Operation::KeyReleased));
        let _ = receiver.try_recv().expect("right Control filled the channel");
        input.flush(&target);
        let RdpInputEvent::FastPath(events) = receiver.try_recv().expect("queued security chord") else {
            unreachable!()
        };
        assert_eq!(
            events.as_slice(),
            &[
                KeyboardEvent(F::empty(), 0x38),
                KeyboardEvent(F::EXTENDED, 0x53),
                KeyboardEvent(F::EXTENDED | F::RELEASE, 0x53),
                KeyboardEvent(F::EXTENDED | F::RELEASE, 0x1d),
                KeyboardEvent(F::RELEASE, 0x38),
            ]
        );
        assert!(input.database.keyboard_state().not_any());
    }

    #[test]
    fn ctrl_alt_end_never_uses_altgr_or_a_released_modifier_or_releases_a_physical_delete() {
        let ctrl = Scancode::from_u8(false, 0x1d);
        let alt = Scancode::from_u8(false, 0x38);
        let altgr = Scancode::from_u8(true, 0x38);
        let delete = Scancode::from_u8(true, 0x53);
        let end = Scancode::from_u8(true, 0x4f);
        for keys in [&[][..], &[ctrl, altgr], &[alt, ctrl, delete]] {
            let (sender, _receiver) = RdpInputSender::channel(8);
            let target = InputTarget::Direct(sender);
            let mut input = InputQueue::default();
            for &key in keys {
                input.press_key(&target, key, false);
            }
            input.press_key(&target, end, false);
            assert!(input.held(end));
            assert_eq!(input.held(delete), keys.contains(&delete));
            input.release_all(&target);
            assert!(input.database.keyboard_state().not_any());
        }
        let (sender, _receiver) = RdpInputSender::channel(1);
        let target = InputTarget::Direct(sender);
        let mut input = InputQueue::default();
        input.press_key(&target, alt, false);
        input.press_key(&target, ctrl, false);
        input.send(&target, [Operation::KeyReleased(ctrl)]);
        input.press_key(&target, end, false);
        assert!(input.held(end));
    }

    #[test]
    fn composed_text_keeps_surrogate_pairs_in_one_bounded_batch() {
        let (sender, mut receiver) = RdpInputSender::channel(8);
        let target = InputTarget::Direct(sender);
        let mut input = InputQueue::default();
        let count = InputQueue::BATCH * 2 + 1;
        input.commit_text(&target, &"😀".repeat(count));
        let mut total = 0;
        while let Ok(RdpInputEvent::FastPath(events)) = receiver.try_recv() {
            assert!(events.len() <= 255);
            assert_eq!(events.len() % 4, 0);
            total += events.len();
        }
        assert_eq!(total, count * 4);
        assert!(input.database.release_all().is_empty());
    }

    #[test]
    fn a_release_waits_for_channel_capacity_and_is_retried() {
        let (sender, mut receiver) = RdpInputSender::channel(1);
        let target = InputTarget::Direct(sender);
        let mut input = InputQueue::default();
        let key = Scancode::from_u8(false, 0x1D);
        input.send(&target, [Operation::KeyPressed(key)]);
        input.send(&target, [Operation::KeyReleased(key)]);
        assert!(input.database.keyboard_state().any());
        assert!(input.deadline().is_some());
        let _ = receiver.try_recv().expect("an accepted input event is queued");
        input.flush(&target);
        assert!(!input.database.keyboard_state().any());
        assert!(receiver.try_recv().is_ok(), "the release was delivered");
        assert!(input.pending.is_empty());
        assert!(input.deadline().is_none());
    }

    #[test]
    fn adjacent_motion_is_coalesced_without_reordering_button_edges() {
        let (sender, mut receiver) = RdpInputSender::channel(1);
        let target = InputTarget::Direct(sender);
        let mut input = InputQueue::default();
        input.send(&target, [Operation::MouseButtonPressed(MouseButton::Left)]);
        for x in 1..1000 {
            input.send(&target, [Operation::MouseMove(MousePosition { x, y: 1 })]);
        }
        input.send(&target, [Operation::MouseButtonReleased(MouseButton::Left)]);
        assert_eq!(input.pending.len(), 2);
        assert!(matches!(
            input.pending[0],
            Operation::MouseMove(MousePosition { x: 999, y: 1 })
        ));
        let _ = receiver.try_recv().expect("an accepted input event is queued");
        input.flush(&target);
        assert!(!input.database.mouse_buttons_state().any());
        let event = receiver.try_recv().expect("an accepted input event is queued");
        assert!(
            matches!(event, RdpInputEvent::FastPath(ref events) if events.len() == 2),
            "the motion and release travel together"
        );
    }

    #[test]
    fn released_buttons_follow_queued_key_releases() {
        let (sender, mut receiver) = RdpInputSender::channel(1);
        let target = InputTarget::Direct(sender);
        let mut input = InputQueue::default();
        let key = Scancode::from_u8(false, 0x1D);
        input.send(
            &target,
            [
                Operation::KeyPressed(key),
                Operation::MouseButtonPressed(MouseButton::Left),
            ],
        );
        input.send(&target, [Operation::KeyReleased(key)]);
        input.release_buttons(&target);
        assert!(matches!(input.pending[0], Operation::KeyReleased(_)));
        assert!(matches!(
            input.pending[1],
            Operation::MouseButtonReleased(MouseButton::Left)
        ));
        let _ = receiver.try_recv().expect("an accepted input event is queued");
        input.flush(&target);
        assert!(!input.database.keyboard_state().any());
        assert!(!input.database.mouse_buttons_state().any());
    }

    #[test]
    fn a_repeated_capture_keeps_a_queued_release_ahead_of_later_keys() {
        let (sender, mut receiver) = RdpInputSender::channel(1);
        let target = InputTarget::Direct(sender);
        let mut input = InputQueue::default();
        let key = Scancode::from_u8(false, 0x1D);
        input.send(&target, [Operation::MouseButtonPressed(MouseButton::Left)]);
        input.release_buttons(&target);
        input.send(&target, [Operation::KeyPressed(key)]);
        input.release_buttons(&target);
        assert_eq!(input.pending.len(), 2);
        assert!(matches!(
            input.pending[0],
            Operation::MouseButtonReleased(MouseButton::Left)
        ));
        assert!(matches!(input.pending[1], Operation::KeyPressed(_)));
        let _ = receiver.try_recv().expect("an accepted input event is queued");
        input.flush(&target);
        assert!(!input.database.mouse_buttons_state().any());
    }

    #[test]
    fn focus_or_modal_capture_releases_buttons_and_keys_even_when_full() {
        let (sender, mut receiver) = RdpInputSender::channel(1);
        let target = InputTarget::Direct(sender);
        let mut input = InputQueue::default();
        input.send(&target, [Operation::MouseButtonPressed(MouseButton::Left)]);
        let _ = receiver.try_recv().expect("an accepted input event is queued");
        input.send(&target, [Operation::KeyPressed(Scancode::from_u8(false, 0x1D))]);
        input.release_all(&target);
        while !input.pending.is_empty() {
            let _ = receiver.try_recv().expect("an accepted input event is queued");
            input.flush(&target);
        }
        assert!(!input.database.keyboard_state().any());
        assert!(!input.database.mouse_buttons_state().any());
    }

    #[test]
    fn a_wheel_is_discarded_with_its_position_on_overflow() {
        let (sender, _receiver) = RdpInputSender::channel(1);
        let target = InputTarget::Direct(sender);
        let mut input = InputQueue::default();
        let key = Scancode::from_u8(false, 0x1D);
        input.send(&target, [Operation::KeyPressed(key)]);
        input.enqueue(std::iter::repeat_n(Operation::KeyPressed(key), InputQueue::LIMIT));
        input.wheel(
            &target,
            MousePosition { x: 7, y: 4 },
            MouseScrollDelta::LineDelta(0.0, 1.0),
        );
        assert!(matches!(input.pending.front(), Some(Operation::KeyReleased(_))));
        assert_eq!(input.pending.len(), 1);
    }

    #[test]
    fn saturation_is_bounded_and_preserves_releases_for_accepted_holds() {
        let (sender, mut receiver) = RdpInputSender::channel(1);
        let target = InputTarget::Direct(sender);
        let mut input = InputQueue::default();
        let key = Scancode::from_u8(false, 0x1D);
        input.send(&target, [Operation::KeyPressed(key)]);
        for _ in 0..=InputQueue::LIMIT {
            input.send(&target, [Operation::KeyPressed(key)]);
        }
        assert_eq!(input.pending.len(), 1);
        assert!(matches!(input.pending[0], Operation::KeyReleased(_)));
        let _ = receiver.try_recv().expect("an accepted input event is queued");
        input.flush(&target);
        assert!(!input.database.keyboard_state().any());
        assert!(receiver.try_recv().is_ok());
    }

    #[test]
    fn a_closed_channel_discards_pending_input_and_local_holds() {
        let (sender, receiver) = RdpInputSender::channel(1);
        let target = InputTarget::Direct(sender);
        let mut input = InputQueue::default();
        input.send(&target, [Operation::KeyPressed(Scancode::from_u8(false, 0x1D))]);
        drop(receiver);
        input.release_all(&target);
        assert!(input.pending.is_empty());
        assert!(input.deadline().is_none());
        assert!(!input.database.keyboard_state().any());
    }

    #[test]
    fn an_unavailable_rpc_session_does_not_retry_or_replay_input() {
        let daemon = Daemon::with_overlay(ironrdp_propertyset::PropertySet::new());
        let target = InputTarget::Rpc(Arc::new(daemon));
        let mut input = InputQueue::default();
        input.send(&target, [Operation::KeyPressed(Scancode::from_u8(false, 0x1D))]);
        assert!(input.pending.is_empty());
        assert!(input.deadline().is_none());
        assert!(!input.database.keyboard_state().any());
    }
}

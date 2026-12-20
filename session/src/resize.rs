//! Window resize scheduling and temporary display scaling.

use std::time::{Duration, Instant};

use ironrdp_daemon::daemon::FrameOrigin;
use winit::dpi::PhysicalSize;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Target {
    pub size: PhysicalSize<u32>,
    pub scale: u32,
}

impl Target {
    /// Use physical pixels for the initial desktop. Only an automatic full-screen
    /// session should substitute the monitor for the configured window geometry.
    pub fn initial(
        configured: PhysicalSize<u32>,
        monitor: Option<PhysicalSize<u32>>,
        auto_size: bool,
        keep_resolution: bool,
        configured_scale: Option<u32>,
        window_scale: u32,
    ) -> Self {
        if keep_resolution {
            return Self {
                size: configured,
                scale: configured_scale.unwrap_or(0),
            };
        }
        let size = monitor
            .filter(|size| auto_size && size.width > 0 && size.height > 0)
            .map(|size| PhysicalSize::new((size.width & !1).clamp(200, 8192), size.height.clamp(200, 8192)))
            .unwrap_or(configured);
        Self {
            size,
            scale: configured_scale.unwrap_or(window_scale),
        }
    }
}

/// Send one layout after the window manager settles. During a drag the window can
/// show a scaled preview without making Windows rebuild every intermediate desktop.
pub(crate) struct Resize {
    sent: Target,
    wayland: bool,
    pending: Option<(Target, Instant)>,
    preview_until: Option<Instant>,
    size_chosen: bool,
    rpc_origin: Option<FrameOrigin>,
}

impl Resize {
    pub fn new(initial: PhysicalSize<u32>, scale: u32, wayland: bool) -> Self {
        Self {
            sent: Target { size: initial, scale },
            wayland,
            pending: None,
            preview_until: None,
            size_chosen: false,
            rpc_origin: None,
        }
    }

    /// A new RPC session or logon has its own layout. Reapply a chosen window
    /// size once, even if the last desktop accepted the same request. Leave a
    /// server-selected resolution alone until the user sizes the window.
    pub fn rpc_desktop(&mut self, origin: FrameOrigin, desktop: PhysicalSize<u32>, window: Target, now: Instant) {
        if self.rpc_origin == Some(origin) {
            return;
        }
        self.rpc_origin = Some(origin);
        if !self.size_chosen || self.pending.is_some() {
            return;
        }
        if window.size.width & !1 == desktop.width && window.size.height == desktop.height {
            self.sent = window;
            self.cancel();
            return;
        }
        self.sent = Target {
            size: desktop,
            scale: window.scale,
        };
        self.request(window.size, window.scale, now);
    }

    pub fn request(&mut self, size: PhysicalSize<u32>, scale: u32, now: Instant) {
        if size.width == 0 || size.height == 0 {
            self.cancel();
            return;
        }
        self.size_chosen |= size != self.sent.size;
        let target = Target { size, scale };
        if target == self.sent {
            self.pending = None;
            return;
        }
        if self.pending.is_some_and(|(queued, _)| queued == target) {
            return;
        }
        // A Wayland configure already carries the compositor's chosen size.
        // Send a snap at the end of this event batch, before drawing the
        // preview. Other backends may still deliver a paired configure.
        // During a drag, even small steps can add up to a large distance.
        let dx = size.width.abs_diff(self.sent.size.width);
        let dy = size.height.abs_diff(self.sent.size.height);
        // A coordinated change of both dimensions also covers moving
        // between nearby display modes. A single edge needs more travel.
        let two_axes = dx.min(dy) >= 48 && dx.saturating_add(dy) >= 128;
        let quiet_ms = if self.pending.is_some() {
            60
        } else if size == self.sent.size || dx.max(dy) >= 240 || two_axes {
            if self.wayland { 0 } else { 4 }
        } else if dx.max(dy) >= 96 {
            20
        } else {
            60
        };
        self.pending = Some((target, now + Duration::from_millis(quiet_ms)));
        self.preview_until = Some(now + Duration::from_secs(3));
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.pending
            .map(|(_, time)| time)
            .into_iter()
            .chain(self.preview_until)
            .min()
    }

    fn due(&self, now: Instant) -> Option<Target> {
        self.pending.filter(|(_, time)| *time <= now).map(|(target, _)| target)
    }

    /// While a preview is being drawn, a newer size may already have reached
    /// the compositor even if winit hasn't dispatched its resize event yet.
    /// Check once at the deadline, outside the pointer and frame paths.
    pub fn ready(&mut self, now: Instant, current_size: impl FnOnce() -> PhysicalSize<u32>) -> Option<Target> {
        let target = self.due(now)?;
        let latest = current_size();
        if latest != target.size {
            self.request(latest, target.scale, now);
            return None;
        }
        Some(target)
    }

    pub fn sent(&mut self) {
        if let Some((target, _)) = self.pending.take() {
            self.sent = target;
        }
    }

    pub fn cancel(&mut self) {
        self.pending = None;
        self.preview_until = None;
    }

    pub fn retry(&mut self, now: Instant) {
        if let Some((_, deadline)) = &mut self.pending {
            *deadline = now + Duration::from_millis(4);
        }
    }

    pub fn preview(&self) -> bool {
        self.preview_until.is_some()
    }

    pub fn presented(&mut self, size: PhysicalSize<u32>, desktop: (u16, u16)) {
        // Windows accepts even widths. Once its image is within a pixel of
        // the requested layout, keep text sharp and pad the last column.
        if size.width & !1 == u32::from(desktop.0) && size.height == u32::from(desktop.1) {
            self.preview_until = None;
        }
    }

    pub fn expire(&mut self, now: Instant) -> bool {
        if self.preview_until.is_some_and(|until| until <= now) {
            self.preview_until = None;
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn size(width: u32) -> PhysicalSize<u32> {
        PhysicalSize::new(width, 800)
    }

    #[test]
    fn rpc_layout_follows_a_chosen_window_only_once_per_logon() {
        let now = Instant::now();
        let mut resize = Resize::new(size(1024), 100, false);
        let initial = Target {
            size: size(1024),
            scale: 100,
        };
        let first = FrameOrigin {
            session_id: 1,
            logon: 1,
        };
        let second = FrameOrigin {
            session_id: 2,
            logon: 1,
        };
        resize.rpc_desktop(first, size(1920), initial, now);
        assert_eq!(resize.deadline(), None);

        let chosen = Target {
            size: size(1301),
            scale: 125,
        };
        resize.request(chosen.size, chosen.scale, now);
        let deadline = resize.deadline();
        resize.rpc_desktop(second, size(1920), chosen, now + Duration::from_millis(5));
        assert_eq!(resize.deadline(), deadline);
        resize.sent();
        resize.rpc_desktop(second, size(1920), chosen, now);
        assert!(resize.pending.is_none());

        let relogin = FrameOrigin { logon: 2, ..second };
        resize.rpc_desktop(relogin, size(1920), chosen, now);
        assert_eq!(resize.due(now + Duration::from_millis(20)), Some(chosen));
        resize.sent();
        resize.rpc_desktop(
            FrameOrigin {
                session_id: 3,
                logon: 1,
            },
            size(1300),
            chosen,
            now,
        );
        assert_eq!(resize.deadline(), None);
    }

    #[test]
    fn initial_display_honors_monitor_dpi_and_explicit_geometry() {
        let window = size(1200);
        let monitor = Some(PhysicalSize::new(2560, 1440));
        let target = Target::initial(window, monitor, true, false, None, 150);
        assert_eq!(Some(target.size), monitor);
        assert_eq!(target.scale, 150);
        let mut resize = Resize::new(target.size, target.scale, false);
        resize.request(target.size, 150, Instant::now());
        assert_eq!(resize.deadline(), None);
        assert_eq!(
            Target::initial(window, monitor, false, false, Some(125), 200),
            Target {
                size: window,
                scale: 125
            }
        );
        assert_eq!(
            Target::initial(window, monitor, true, true, None, 150),
            Target { size: window, scale: 0 }
        );
        assert_eq!(Target::initial(window, None, true, false, None, 150).size, window);
        assert_eq!(
            Target::initial(window, Some(PhysicalSize::new(0, 0)), true, false, None, 150).size,
            window
        );
        assert_eq!(
            Target::initial(window, Some(PhysicalSize::new(1365, 768)), true, false, None, 100)
                .size
                .width,
            1364
        );
    }

    #[test]
    fn wayland_sends_a_confirmed_snap_before_drawing_but_still_coalesces_drag_steps() {
        let mut resize = Resize::new(size(1200), 100, true);
        let now = Instant::now();
        resize.request(size(1600), 100, now);
        assert_eq!(resize.ready(now, || size(1600)).map(|t| t.size), Some(size(1600)));
        resize.sent();
        resize.request(size(1610), 100, now);
        for n in 2..=35_u32 {
            let time = now + Duration::from_millis(u64::from(n) * 10);
            resize.request(size(1600 + n * 10), 100, time);
            assert!(resize.due(time).is_none());
        }
        assert_eq!(
            resize.due(now + Duration::from_millis(410)).map(|t| t.size),
            Some(size(1950))
        );
    }

    #[test]
    fn wayland_rechecks_a_snap_if_the_compositor_has_already_moved_on() {
        let mut resize = Resize::new(size(1200), 100, true);
        let now = Instant::now();
        resize.request(size(1600), 100, now);
        assert!(resize.ready(now, || size(1632)).is_none());
        assert!(resize.due(now).is_none());
        let next = now + Duration::from_millis(60);
        assert_eq!(resize.ready(next, || size(1632)).map(|t| t.size), Some(size(1632)));
        resize.retry(next);
        assert!(resize.due(next).is_none());
        assert!(resize.due(next + Duration::from_millis(4)).is_some());
    }

    #[test]
    fn a_large_window_jump_or_a_scale_change_is_ready_in_one_120_hz_frame() {
        let mut resize = Resize::new(size(1200), 100, false);
        let now = Instant::now();
        for (size, scale) in [
            (size(1500), 100),
            (size(1500), 150),
            (PhysicalSize::new(1340, size(1500).height + 120), 150),
        ] {
            resize.request(size, scale, now);
            assert!(resize.due(now).is_none());
            assert!(resize.preview());
            assert_eq!(
                resize.ready(now + Duration::from_millis(8), || size),
                Some(Target { size, scale })
            );
            resize.sent();
        }
    }

    #[test]
    fn nearby_display_modes_and_a_drag_to_the_same_size_have_different_deadlines() {
        let start = Instant::now();
        let initial = PhysicalSize::new(1200, 900);
        let final_size = PhysicalSize::new(1280, 960);
        let mut resize = Resize::new(initial, 100, false);
        resize.request(final_size, 100, start);
        assert_eq!(
            resize.due(start + Duration::from_millis(8)).map(|r| r.size),
            Some(final_size)
        );
        resize.cancel();

        for step in 1..=10 {
            let now = start + Duration::from_millis(u64::from(step) * 16);
            assert!(resize.due(now).is_none());
            resize.request(PhysicalSize::new(1200 + step * 8, 900 + step * 6), 100, now);
        }
        assert_eq!(
            resize.due(start + Duration::from_millis(225)).map(|r| r.size),
            Some(final_size)
        );
    }

    #[test]
    fn a_second_configure_during_a_jump_keeps_the_drag_delay() {
        let mut resize = Resize::new(size(1200), 100, false);
        let now = Instant::now();
        resize.request(size(1800), 100, now);
        resize.request(size(1780), 100, now + Duration::from_millis(3));
        assert!(resize.due(now + Duration::from_millis(50)).is_none());
        assert_eq!(
            resize.due(now + Duration::from_millis(64)).map(|r| r.size),
            Some(size(1780))
        );
    }

    #[test]
    fn dragging_sends_the_last_size_once_and_retries_without_a_new_event() {
        let mut resize = Resize::new(size(1200), 100, false);
        let now = Instant::now();
        for i in 0..30 {
            let time = now + Duration::from_millis(i * 16);
            assert!(resize.due(time).is_none());
            resize.request(size(1300 + i as u32), 125, time);
        }
        let settled = now + Duration::from_millis(530);
        let target = resize.due(settled).expect("drag ended");
        assert_eq!(target.size, size(1329));
        assert_eq!(target.scale, 125);
        resize.retry(settled);
        assert!(resize.due(settled).is_none());
        assert_eq!(resize.due(settled + Duration::from_millis(5)), Some(target));
        resize.sent();
        assert!(resize.due(settled + Duration::from_secs(1)).is_none());
        resize.request(size(1329), 125, settled);
        assert!(resize.due(settled + Duration::from_secs(1)).is_none());
    }

    #[test]
    fn compositor_jitter_between_small_steps_does_not_send_intermediate_layouts() {
        let mut resize = Resize::new(size(1200), 100, false);
        let now = Instant::now();
        for step in 1..=10 {
            let time = now + Duration::from_millis(u64::from(step) * 45);
            assert!(resize.due(time).is_none());
            resize.request(size(1200 + 12 * step), 100, time);
        }
        let final_size = resize.due(now + Duration::from_millis(515)).expect("settled");
        assert_eq!(final_size.size, size(1320));
    }

    #[test]
    fn a_resize_queued_behind_a_slow_present_replaces_the_stale_request() {
        let mut resize = Resize::new(size(1200), 100, false);
        let now = Instant::now();
        resize.request(size(1220), 125, now);
        assert!(
            resize
                .ready(now, || unreachable!("too early to query the window"))
                .is_none()
        );
        let late = now + Duration::from_millis(80);
        assert!(resize.ready(late, || size(1380)).is_none());
        assert!(resize.due(late).is_none());
        let settled = late + Duration::from_millis(65);
        let target = resize.ready(settled, || size(1380)).expect("only the final layout");
        assert_eq!(
            target,
            Target {
                size: size(1380),
                scale: 125
            }
        );
        assert!(resize.ready(settled, || size(1200)).is_none());
        // Returning to the original dimensions still needs the new DPI.
        let scale_change = resize
            .ready(settled + Duration::from_millis(65), || size(1200))
            .expect("scale-only request");
        assert_eq!(
            scale_change,
            Target {
                size: size(1200),
                scale: 125
            }
        );
        resize.sent();
        assert!(resize.due(settled + Duration::from_secs(1)).is_none());
    }

    #[test]
    fn an_odd_width_finishes_the_preview_as_soon_as_the_even_desktop_arrives() {
        let mut resize = Resize::new(size(1200), 100, false);
        resize.request(size(1399), 100, Instant::now());
        resize.sent();
        resize.presented(size(1399), (1200, 800));
        assert!(resize.preview());
        resize.presented(size(1399), (1398, 800));
        assert!(resize.deadline().is_none());
    }

    #[test]
    fn resizing_back_cancels_a_pending_request_but_not_one_already_sent() {
        let mut resize = Resize::new(size(1200), 100, false);
        let now = Instant::now();
        let later = now + Duration::from_secs(1);
        resize.request(size(1500), 100, now);
        resize.request(size(1200), 100, now);
        assert!(resize.due(later).is_none());
        resize.request(size(1500), 100, now);
        assert!(resize.due(later).is_some());
        resize.sent();
        resize.request(size(1200), 100, later);
        assert!(resize.due(later + Duration::from_millis(40)).is_some());
    }

    #[test]
    fn minimize_never_sends_a_tiny_desktop_or_an_old_layout() {
        let mut resize = Resize::new(size(1200), 100, false);
        let now = Instant::now();
        resize.request(size(1500), 100, now);
        resize.request(size(0), 100, now);
        assert!(resize.deadline().is_none());
        resize.request(size(1200), 150, now);
        assert!(resize.due(now + Duration::from_millis(40)).is_some(), "scale changed");
    }

    #[test]
    fn a_delayed_or_refused_resize_cannot_leave_the_preview_active_forever() {
        let mut resize = Resize::new(size(1200), 100, false);
        let now = Instant::now();
        resize.request(size(1500), 100, now);
        resize.sent();
        assert!(resize.preview());
        assert!(resize.expire(now + Duration::from_secs(5)));
        assert!(!resize.preview());
        assert!(resize.deadline().is_none());
    }
}

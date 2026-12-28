//! Decides when the computer should stop sending a desktop nobody can see.

use std::time::{Duration, Instant};

/// Coming back costs a repaint of the whole desktop, so switching windows quickly must not pause.
const HIDDEN_DELAY: Duration = Duration::from_secs(1);
/// Wayland has no hidden state that winit passes on. A compositor instead stops asking a window
/// it doesn't show for frames, while a visible window waits a few refreshes at the most.
const UNDRAWN_DELAY: Duration = Duration::from_secs(2);

#[derive(Default)]
pub(crate) struct Visibility {
    /// When the connection had a picture to come back to.
    ready: Option<Instant>,
    /// Since when the window system has reported the window as hidden.
    hidden: Option<Instant>,
    /// Since when a new picture has waited for the compositor to ask for a frame.
    /// A still desktop draws nothing, so it never waits.
    undrawn: Option<Instant>,
    paused: bool,
}

impl Visibility {
    /// A paused connection would never show its first picture, nor finish connecting.
    pub fn connecting(&mut self) {
        self.ready = None;
    }

    pub fn ready(&mut self, now: Instant) {
        self.ready.get_or_insert(now);
    }

    pub fn set_hidden(&mut self, hidden: bool, now: Instant) {
        self.hidden = hidden.then(|| self.hidden.unwrap_or(now));
    }

    pub fn frame_requested(&mut self, now: Instant) {
        self.undrawn.get_or_insert(now);
    }

    pub fn frame_due(&mut self) {
        self.undrawn = None;
    }

    pub fn paused(&self) -> bool {
        self.paused
    }

    fn pause_at(&self) -> Option<Instant> {
        let ready = self.ready?;
        let hidden = self.hidden.map(|since| since.max(ready) + HIDDEN_DELAY);
        let undrawn = self.undrawn.map(|since| since.max(ready) + UNDRAWN_DELAY);
        hidden.into_iter().chain(undrawn).min()
    }

    pub fn deadline(&self) -> Option<Instant> {
        if self.paused { None } else { self.pause_at() }
    }

    /// Whether the computer has to be told to pause or to resume.
    pub fn update(&mut self, now: Instant) -> Option<bool> {
        let paused = match self.pause_at() {
            // Another reason to pause may take over from the first with a later deadline.
            Some(at) => self.paused || at <= now,
            None => false,
        };
        (core::mem::replace(&mut self.paused, paused) != paused).then_some(paused)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn ms(milliseconds: u64) -> Duration {
        Duration::from_millis(milliseconds)
    }

    #[test]
    fn a_window_hidden_for_a_moment_never_pauses() {
        let mut now = Instant::now();
        let mut visibility = Visibility::default();
        visibility.ready(now);
        for _ in 0..20 {
            visibility.set_hidden(true, now);
            now += ms(900);
            assert_eq!(visibility.update(now), None);
            visibility.set_hidden(false, now);
            assert_eq!(visibility.update(now), None);
            now += ms(10);
        }
        visibility.set_hidden(true, now);
        // A repeated report must not postpone the pause.
        visibility.set_hidden(true, now + ms(999));
        assert_eq!(visibility.deadline(), Some(now + HIDDEN_DELAY));
        assert_eq!(visibility.update(now + HIDDEN_DELAY), Some(true));
        assert_eq!(visibility.deadline(), None);
        visibility.set_hidden(false, now + ms(1001));
        assert_eq!(visibility.update(now + ms(1001)), Some(false));
    }

    #[test]
    fn only_a_frame_the_compositor_never_asks_for_counts_as_hidden() {
        let now = Instant::now();
        let mut visibility = Visibility::default();
        visibility.ready(now);
        // Nothing to draw.
        assert_eq!(visibility.deadline(), None);
        assert_eq!(visibility.update(now + ms(60_000)), None);
        // A slow compositor.
        visibility.frame_requested(now);
        assert_eq!(visibility.update(now + ms(1900)), None);
        visibility.frame_due();
        assert_eq!(visibility.update(now + ms(60_000)), None);
        // Later pictures join the one already waiting.
        visibility.frame_requested(now);
        visibility.frame_requested(now + ms(1900));
        assert_eq!(visibility.update(now + UNDRAWN_DELAY), Some(true));
        visibility.frame_due();
        assert_eq!(visibility.update(now + UNDRAWN_DELAY), Some(false));
    }

    #[test]
    fn a_connection_is_never_paused_before_its_picture_arrives() {
        let now = Instant::now();
        let mut visibility = Visibility::default();
        visibility.set_hidden(true, now);
        assert_eq!(visibility.deadline(), None);
        assert_eq!(visibility.update(now + ms(30_000)), None);
        visibility.ready(now + ms(30_000));
        visibility.ready(now + ms(30_500));
        assert_eq!(visibility.update(now + ms(30_900)), None);
        assert_eq!(visibility.update(now + ms(31_000)), Some(true));
        // Reconnecting while still hidden.
        visibility.connecting();
        assert_eq!(visibility.update(now + ms(40_000)), Some(false));
        assert_eq!(visibility.deadline(), None);
        visibility.ready(now + ms(45_000));
        assert_eq!(visibility.update(now + ms(46_000)), Some(true));
    }

    #[test]
    fn a_second_reason_to_pause_keeps_the_first_pause() {
        let now = Instant::now();
        let mut visibility = Visibility::default();
        visibility.ready(now);
        visibility.set_hidden(true, now);
        assert_eq!(visibility.update(now + ms(1000)), Some(true));
        visibility.frame_requested(now + ms(1000));
        visibility.set_hidden(false, now + ms(1100));
        assert_eq!(visibility.update(now + ms(1100)), None);
        visibility.frame_due();
        assert_eq!(visibility.update(now + ms(1200)), Some(false));
    }
}

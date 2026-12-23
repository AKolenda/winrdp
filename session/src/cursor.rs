//! Keep the remote cursor separate from the pointer used by the local controls.

use std::sync::{Arc, Weak};

use ironrdp::graphics::pointer::DecodedPointer;
use winit::event_loop::ActiveEventLoop;
use winit::window::{Cursor, CustomCursor, Window};

pub(crate) struct SessionCursor {
    remote: Option<Cursor>,
    local: bool,
    shapes: Vec<(Weak<DecodedPointer>, CustomCursor)>,
}

impl SessionCursor {
    pub fn new(visible: bool) -> Self {
        Self {
            remote: visible.then(Cursor::default),
            local: false,
            shapes: Vec::new(),
        }
    }

    fn current(&self) -> Option<Cursor> {
        if self.local {
            Some(Cursor::default())
        } else {
            self.remote.clone()
        }
    }

    pub fn local(&self) -> bool {
        self.local
    }

    pub fn use_local(&mut self, window: &Window, local: bool) {
        if self.local != local {
            self.local = local;
            self.apply(window);
        }
    }

    pub fn set_remote(&mut self, window: &Window, cursor: Option<Cursor>) {
        self.remote = cursor;
        if !self.local {
            self.apply(window);
        }
    }

    pub fn apply(&self, window: &Window) {
        if let Some(cursor) = self.current() {
            window.set_cursor(cursor);
            window.set_cursor_visible(true);
        } else {
            window.set_cursor_visible(false);
        }
    }

    /// Reuse the platform cursor for repeated references to a server cache entry.
    pub fn bitmap(&mut self, event_loop: &ActiveEventLoop, window: &Window, pointer: Arc<DecodedPointer>) {
        if pointer.width == 0 || pointer.height == 0 {
            self.set_remote(window, None);
            return;
        }
        let key = Arc::downgrade(&pointer);
        if let Some((_, cursor)) = self.shapes.iter().find(|(cached, _)| cached.ptr_eq(&key)) {
            self.set_remote(window, Some(cursor.clone().into()));
            return;
        }
        let (width, height) = (pointer.width, pointer.height);
        let (hot_x, hot_y) = (pointer.hotspot_x, pointer.hotspot_y);
        let rgba = match Arc::try_unwrap(pointer) {
            Ok(pointer) => pointer.bitmap_data,
            Err(shared) => shared.bitmap_data.clone(),
        };
        match CustomCursor::from_rgba(rgba, width, height, hot_x, hot_y) {
            Ok(source) => {
                let cursor = event_loop.create_custom_cursor(source);
                self.set_remote(window, Some(cursor.clone().into()));
                self.shapes.retain(|(cached, _)| cached.strong_count() > 0);
                if key.strong_count() > 0 {
                    if self.shapes.len() == 8 {
                        self.shapes.remove(0);
                    }
                    self.shapes.push((key, cursor));
                }
            }
            Err(error) => {
                tracing::warn!(?error, "Unable to use the remote cursor bitmap");
                self.set_remote(window, Some(Cursor::default()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_latest_remote_cursor_returns_after_local_controls_close() {
        let mut cursor = SessionCursor::new(false);
        assert_eq!(cursor.current(), None);
        cursor.local = true;
        assert_eq!(cursor.current(), Some(Cursor::default()));
        let text = Cursor::from(winit::window::CursorIcon::Text);
        cursor.remote = Some(text.clone());
        assert_eq!(cursor.current(), Some(Cursor::default()));
        cursor.local = false;
        assert_eq!(cursor.current(), Some(text));
    }
}

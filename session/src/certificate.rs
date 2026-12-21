//! Local decisions for certificates that failed the platform trust or name check.
//! The TLS handshake waits on the connection thread, never on the window thread.

use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, SyncSender};
use std::time::Duration;

use ab_glyph::FontVec;
use sha2::{Digest as _, Sha256};
use winit::dpi::PhysicalSize;
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::event_loop::EventLoopProxy;
use winit::keyboard::{Key, NamedKey};

use crate::app::SessionEvent;
use crate::drawing::{draw_text, load_font, outline, rounded_fill, text_width};

fn fingerprint(bytes: &[u8]) -> String {
    format!("{:X}", Sha256::digest(bytes))
}

#[derive(Clone)]
struct Identity {
    endpoint: String,
    current: String,
    previous: Option<String>,
}

fn read_pin(path: &Path) -> io::Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(hash) if hash.len() == 64 && hash.bytes().all(|c| c.is_ascii_hexdigit()) => {
            Ok(Some(hash.to_ascii_uppercase()))
        }
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid saved certificate fingerprint",
        )),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn verify(directory: &Path, endpoint: &str, der: &[u8], confirm: impl FnOnce(&Identity) -> bool) -> io::Result<bool> {
    let path = directory.join(format!(
        "{}.sha256",
        fingerprint(endpoint.to_ascii_lowercase().as_bytes())
    ));
    let current = fingerprint(der);
    let previous = read_pin(&path)?;
    if previous.as_ref() == Some(&current) {
        return Ok(true);
    }
    let identity = Identity {
        endpoint: endpoint.to_owned(),
        current,
        previous,
    };
    if !confirm(&identity) {
        return Ok(false);
    }

    // A second window might have been answered while this question was open.
    // Lock only the commit, then check that the user saw the pin being replaced.
    fs::create_dir_all(directory)?;
    let lock = fs::File::options()
        .create(true)
        .append(true)
        .open(directory.join(".lock"))?;
    lock.try_lock()?;
    let latest = read_pin(&path)?;
    if latest != identity.previous {
        return Ok(latest.as_ref() == Some(&identity.current));
    }
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    file.write_all(identity.current.as_bytes())?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(true)
}

/// A one-shot prompt sent to the local window while the handshake is paused.
pub struct Request {
    identity: Identity,
    reply: SyncSender<bool>,
}

pub(crate) fn verifier(
    directory: PathBuf,
    proxy: EventLoopProxy<SessionEvent>,
) -> impl Fn(&[u8], &str, &str) -> bool + Send + Sync + 'static {
    move |der, endpoint, _error| {
        verify(&directory, endpoint, der, |identity| {
            let (reply, answer) = mpsc::sync_channel(1);
            let request = Request {
                identity: identity.clone(),
                reply,
            };
            if proxy.send_event(SessionEvent::Certificate(request)).is_err() {
                return false;
            }
            match answer.recv_timeout(Duration::from_secs(90)) {
                Ok(approved) => approved,
                Err(_) => {
                    let _ = proxy.send_event(SessionEvent::CertificateExpired);
                    false
                }
            }
        })
        .unwrap_or_else(|e| {
            tracing::error!(%e, "Could not verify the saved server certificate");
            false
        })
    }
}

const WIDTH: usize = 512;
const PAD: usize = 24;
const BUTTON_W: usize = 110;
const BUTTON_H: usize = 36;
const INK: u32 = 0x001b2738;
const MUTED: u32 = 0x00485869;
const BLUE: u32 = 0x000067c0;
const WARNING: u32 = 0x00a13216;

pub(crate) enum Action {
    Pass,
    Consume,
    Redraw,
    Answer(bool),
}

pub(crate) struct Dialog {
    request: Request,
    font: Option<FontVec>,
    painted: Option<PhysicalSize<u32>>,
    selected: bool,
    hover: Option<bool>,
    pressed: Option<bool>,
}

impl Dialog {
    pub(crate) fn new(request: Request) -> Self {
        Self {
            request,
            font: load_font(),
            painted: None,
            selected: false,
            hover: None,
            pressed: None,
        }
    }

    pub(crate) fn answer(self, approved: bool) {
        let _ = self.request.reply.send(approved);
    }

    fn panel(&self, size: PhysicalSize<u32>) -> Option<(usize, usize, usize)> {
        let id = &self.request.identity;
        let rows = id.endpoint.chars().count().div_ceil(38);
        let h = 268 + rows * 20 + if id.previous.is_some() { 78 } else { 0 };
        let left = (size.width as usize).checked_sub(WIDTH)? / 2;
        let top = (size.height as usize).checked_sub(h)? / 2;
        Some((left, top, h))
    }

    fn button_x(left: usize, approve: bool) -> usize {
        left + WIDTH - PAD - BUTTON_W - if approve { 0 } else { BUTTON_W + 12 }
    }

    fn hit(&self, size: PhysicalSize<u32>, x: f64, y: f64) -> Option<bool> {
        let (left, top, h) = self.panel(size)?;
        let y0 = (top + h - BUTTON_H - PAD) as f64;
        if self.painted != Some(size) || !(y0..y0 + BUTTON_H as f64).contains(&y) {
            return None;
        }
        [false, true].into_iter().find(|choice| {
            let x0 = Self::button_x(left, *choice) as f64;
            (x0..x0 + BUTTON_W as f64).contains(&x)
        })
    }

    pub(crate) fn event(&mut self, size: PhysicalSize<u32>, event: &WindowEvent) -> Action {
        use Action::*;
        match event {
            WindowEvent::CloseRequested => Answer(false),
            WindowEvent::RedrawRequested | WindowEvent::Moved(_) | WindowEvent::Destroyed => Pass,
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } | WindowEvent::Occluded(_) => {
                self.painted = None;
                self.hover = None;
                self.pressed = None;
                self.selected = false;
                Pass
            }
            WindowEvent::Focused(false) | WindowEvent::CursorLeft { .. } => {
                self.hover = None;
                self.pressed = None;
                self.selected = false;
                Redraw
            }
            WindowEvent::KeyboardInput { event, .. } if event.state.is_pressed() && !event.repeat => {
                match event.logical_key {
                    Key::Named(NamedKey::Escape) => Answer(false),
                    Key::Named(NamedKey::Tab) if self.painted == Some(size) => {
                        self.selected = !self.selected;
                        Redraw
                    }
                    Key::Named(NamedKey::Enter) => Answer(self.selected && self.painted == Some(size)),
                    _ => Consume,
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                let hover = self.hit(size, position.x, position.y);
                if self.hover == hover {
                    return Consume;
                }
                self.hover = hover;
                Redraw
            }
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Left,
                ..
            } if self.painted == Some(size) => {
                match state {
                    ElementState::Pressed => self.pressed = self.hover,
                    ElementState::Released => {
                        if let Some(pressed) = self.pressed.take()
                            && self.hover == Some(pressed)
                        {
                            return Answer(pressed);
                        }
                    }
                }
                Consume
            }
            _ => Consume,
        }
    }

    pub(crate) fn paint(&mut self, pixels: &mut [u32], size: PhysicalSize<u32>) {
        let stride = size.width as usize;
        let font = self.font.as_ref();
        pixels.fill(0x001c2532);
        let Some((left, top, h)) = self.panel(size) else {
            self.painted = None;
            draw_text(
                font,
                pixels,
                stride,
                size,
                12,
                8,
                28,
                16.,
                "Enlarge window to verify",
                0x00ffffff,
                false,
            );
            return;
        };
        let id = &self.request.identity;
        let changed = id.previous.is_some();
        let accent = if changed { WARNING } else { BLUE };
        rounded_fill(pixels, stride, left, top, left + WIDTH, top + h, 10., 0x00f9fafc);
        let mut y = top + 18;
        let mut line = |text: &str, px, height, color, bold| {
            draw_text(font, pixels, stride, size, left + PAD, y, height, px, text, color, bold);
            y += height;
        };
        line(
            if changed {
                "Server certificate changed"
            } else {
                "Verify this computer"
            },
            22.,
            34,
            accent,
            true,
        );
        for chunk in id.endpoint.chars().collect::<Vec<_>>().chunks(38) {
            line(&chunk.iter().collect::<String>(), 16., 20, INK, true);
        }
        line(
            if changed {
                "Only replace it if you expected this."
            } else {
                "The certificate is not trusted."
            },
            16.,
            26,
            INK,
            false,
        );
        line("Check the fingerprint with your admin.", 16., 21, INK, false);
        let mut digest = |name, hash: &str| {
            line(name, 14., 28, MUTED, false);
            for row in hash.as_bytes().as_chunks::<32>().0 {
                let groups = row
                    .as_chunks::<8>()
                    .0
                    .iter()
                    .map(|group| String::from_utf8_lossy(group))
                    .collect::<Vec<_>>();
                line(&groups.join(" "), 16., 21, INK, true);
            }
        };
        digest("Presented SHA-256", &id.current);
        if let Some(previous) = &id.previous {
            digest("Previously trusted SHA-256", previous);
        }
        for approve in [false, true] {
            let x = Self::button_x(left, approve);
            let y = top + h - BUTTON_H - PAD;
            let label = if !approve {
                "Cancel"
            } else if changed {
                "Replace"
            } else {
                "Trust"
            };
            let active = self.hover == Some(approve) || self.selected == approve;
            let (bg, fg) = if approve {
                (accent, 0x00ffffff)
            } else {
                (0x00e5eaf1, INK)
            };
            rounded_fill(pixels, stride, x, y, x + BUTTON_W, y + BUTTON_H, 5., bg);
            if active {
                outline(pixels, stride, x - 3, y - 3, BUTTON_W + 6, BUTTON_H + 6, accent);
            }
            let tx = x + BUTTON_W.saturating_sub(text_width(font, 16., label)) / 2;
            draw_text(font, pixels, stride, size, tx, y, BUTTON_H, 16., label, fg, true);
        }
        self.painted = Some(size);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn rejection_does_not_create_a_store_and_approval_is_specific_to_host_and_port() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("certificates");
        assert!(!verify(&dir, "host:3389", b"one", |_| false).unwrap());
        assert!(!dir.exists());
        assert!(verify(&dir, "Host:3389", b"one", |id| id.previous.is_none()).unwrap());
        assert!(verify(&dir, "host:3389", b"one", |_| false).unwrap());
        for endpoint in ["host:3390", "other:3389"] {
            assert!(!verify(&dir, endpoint, b"one", |_| false).unwrap());
        }
        assert!(
            !verify(&dir, "host:3389", b"two", |id| {
                assert_eq!(id.previous, Some(fingerprint(b"one")));
                assert_eq!(id.current, fingerprint(b"two"));
                false
            })
            .unwrap()
        );
        assert!(verify(&dir, "host:3389", b"one", |_| false).unwrap());
        assert!(verify(&dir, "host:3389", b"two", |_| true).unwrap());
        assert!(!verify(&dir, "host:3389", b"one", |_| false).unwrap());
    }

    #[test]
    fn stale_approval_cannot_overwrite_a_newer_decision() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        assert!(verify(dir, "pc", b"one", |_| true).unwrap());
        assert!(
            !verify(dir, "pc", b"two", |_| {
                assert!(verify(dir, "pc", b"three", |_| true).unwrap());
                true
            })
            .unwrap()
        );
        assert!(verify(dir, "pc", b"three", |_| false).unwrap());
    }

    #[test]
    fn damaged_record_is_not_treated_as_first_use() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join(format!("{}.sha256", fingerprint(b"pc")));
        fs::write(&path, "incomplete").unwrap();
        let result = verify(root.path(), "pc", b"one", |_| true);
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
        assert_eq!(fs::read_to_string(&path).unwrap(), "incomplete");
    }

    #[test]
    fn only_a_visible_complete_question_has_clickable_buttons() {
        for previous in [None, Some(fingerprint(b"old"))] {
            let (reply, answer) = mpsc::sync_channel(1);
            let identity = Identity {
                endpoint: "[2001:db8::1]:3389".into(),
                current: fingerprint(b"new"),
                previous,
            };
            let mut dialog = Dialog::new(Request { identity, reply });
            dialog.font = None;
            let size = PhysicalSize::new(640, 480);
            let (left, top, height) = dialog.panel(size).unwrap();
            let x = (Dialog::button_x(left, true) + 20) as f64;
            let y = (top + height - PAD - 10) as f64;
            assert_eq!(dialog.hit(size, x, y), None);
            dialog.paint(&mut vec![0; 640 * 480], size);
            assert_eq!(dialog.hit(size, x, y), Some(true));
            assert_eq!(dialog.hit(size, x - 122., y), Some(false));
            assert!(!dialog.selected);
            let small = PhysicalSize::new(400, 280);
            dialog.paint(&mut vec![0; 400 * 280], small);
            assert_eq!(dialog.hit(small, x, y), None);
            assert_eq!(dialog.hit(size, x, y), None);
            dialog.answer(false);
            assert!(!answer.recv().unwrap());
        }
    }
}

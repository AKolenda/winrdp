//! Read the XKB indicators once at focus changes. A Wayland seat doesn't
//! expose these through winit, so never guess its state from an Xwayland server.

use std::cell::OnceCell;

use ironrdp::input::Operation;
use ironrdp::pdu::input::fast_path::SynchronizeFlags;
use winit::raw_window_handle::{HasDisplayHandle as _, RawDisplayHandle};
use winit::window::Window;
use x11rb::protocol::xkb::{ConnectionExt as _, ID, LedClass};
use x11rb::protocol::xproto::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;

#[derive(Default)]
pub(crate) struct LockKeys(OnceCell<Option<Indicators>>);

impl LockKeys {
    pub fn synchronization(&self, window: &Window) -> Option<Operation> {
        if !matches!(
            window.display_handle().ok()?.as_raw(),
            RawDisplayHandle::Xlib(_) | RawDisplayHandle::Xcb(_)
        ) {
            return None;
        }
        let indicators = self.0.get_or_init(Indicators::open).as_ref()?;
        indicators.read().map(Operation::Synchronize)
    }
}

struct Indicators {
    connection: RustConnection,
    // The keyboard layout can assign the indicators to arbitrary LEDs.
    masks: [u32; 4],
}

impl Indicators {
    fn open() -> Option<Self> {
        let (connection, _) = x11rb::connect(None).ok()?;
        if !connection.xkb_use_extension(1, 0).ok()?.reply().ok()?.supported {
            return None;
        }
        let names: [&[u8]; 4] = [b"Caps Lock", b"Num Lock", b"Scroll Lock", b"Kana"];
        let atoms = names.map(|name| connection.intern_atom(true, name).ok());
        let indicators = atoms.map(|atom| {
            let atom = atom?.reply().ok()?.atom;
            if atom == x11rb::NONE {
                return None;
            }
            connection
                .xkb_get_named_indicator(ID::USE_CORE_KBD.into(), LedClass::DFLT_XI_CLASS, ID::DFLT_XI_ID, atom)
                .ok()
        });
        let masks = indicators.map(|request| {
            request
                .and_then(|cookie| cookie.reply().ok())
                .filter(|reply| reply.found)
                .and_then(|reply| 1u32.checked_shl(u32::from(reply.ndx)))
                .unwrap_or(0)
        });
        // Do not unexpectedly clear the primary locks on a custom keymap.
        (masks[0] != 0 && masks[1] != 0).then_some(Self { connection, masks })
    }

    fn read(&self) -> Option<SynchronizeFlags> {
        let state = self
            .connection
            .xkb_get_indicator_state(ID::USE_CORE_KBD.into())
            .ok()?
            .reply()
            .ok()?
            .state;
        Some(lock_flags(state, self.masks))
    }
}

fn lock_flags(state: u32, masks: [u32; 4]) -> SynchronizeFlags {
    let mut flags = SynchronizeFlags::empty();
    for (mask, flag) in masks.into_iter().zip([
        SynchronizeFlags::CAPS_LOCK,
        SynchronizeFlags::NUM_LOCK,
        SynchronizeFlags::SCROLL_LOCK,
        SynchronizeFlags::KANA_LOCK,
    ]) {
        flags.set(flag, state & mask != 0);
    }
    flags
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uses_named_masks_instead_of_assuming_fixed_led_numbers() {
        let masks = [16, 2, 1, 0];
        assert_eq!(lock_flags(0, masks), SynchronizeFlags::empty());
        assert_eq!(
            lock_flags(18, masks),
            SynchronizeFlags::CAPS_LOCK | SynchronizeFlags::NUM_LOCK
        );
        assert_eq!(lock_flags(9, masks), SynchronizeFlags::SCROLL_LOCK);
    }

    #[test]
    #[ignore = "requires an isolated X server with the standard XKB keymap"]
    fn reads_standard_xkb_indicators() {
        let indicators = Indicators::open().expect("standard XKB indicators");
        assert_eq!(indicators.read(), Some(SynchronizeFlags::empty()));
    }
}

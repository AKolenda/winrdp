//! Physical keys mapped to RDP PC/AT set-1 scan codes.
//!
//! Based on IronRDP viewer keymap, with physical modifiers kept in the same
//! event stream as letters so fast Ctrl+C/Ctrl+V combinations retain ordering.

use ironrdp::input::Scancode;
use winit::keyboard::KeyCode;
#[cfg(windows)]
use winit::{keyboard::PhysicalKey, platform::scancode::PhysicalKeyExtScancode as _};

/// Winit exposes unrecognized Linux keys with the XKB offset already
/// removed. These are evdev KEY_* codes from linux/input-event-codes.h.
pub(crate) fn physical_key(key: winit::keyboard::PhysicalKey) -> Option<KeyCode> {
    match key {
        winit::keyboard::PhysicalKey::Code(code) => Some(code),
        #[cfg(target_os = "linux")]
        winit::keyboard::PhysicalKey::Unidentified(winit::keyboard::NativeKeyCode::Xkb(raw)) => Some(match raw {
            95 => KeyCode::NumpadComma,
            128 => KeyCode::BrowserStop,
            131 => KeyCode::Undo,
            133 => KeyCode::Copy,
            135 => KeyCode::Paste,
            137 => KeyCode::Cut,
            138 => KeyCode::Help,
            140 => KeyCode::LaunchApp2,
            142 => KeyCode::Sleep,
            143 => KeyCode::WakeUp,
            155 => KeyCode::LaunchMail,
            156 => KeyCode::BrowserFavorites,
            157 => KeyCode::LaunchApp1,
            158 => KeyCode::BrowserBack,
            159 => KeyCode::BrowserForward,
            161 => KeyCode::Eject,
            172 => KeyCode::BrowserHome,
            173 => KeyCode::BrowserRefresh,
            217 => KeyCode::BrowserSearch,
            _ => return None,
        }),
        _ => None,
    }
}

/// RDP expects PC/AT set-1 scancodes, while native winit scancodes vary by platform.
///
/// The input queue sends `Pause` separately because [MS-RDPBCGR] 2.2.8.1.2.2.1 requires four events, including `EXTENDED1`, and a single `Scancode` cannot represent it.
///
/// [MS-RDPBCGR]: https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpbcgr/5073f4ed-1e93-45e1-b039-6e30c385867c#section_2.2.8.1.2.2.1
pub(crate) fn map_key_code(key_code: KeyCode) -> Option<(Scancode, bool)> {
    #[cfg(windows)]
    if matches!(key_code, KeyCode::Lang1 | KeyCode::Lang2) {
        let native_scancode = PhysicalKey::Code(key_code).to_scancode()?;
        let scancode = Scancode::from_u16(u16::try_from(native_scancode).ok()?);

        // Korean Lang1 and Lang2 are reported only on release, so flag their required make synthesis.
        return Some((scancode, matches!(native_scancode, 0xE0F1 | 0xE0F2)));
    }

    Some((map_standard_key_code(key_code)?, false))
}

const fn map_standard_key_code(key_code: KeyCode) -> Option<Scancode> {
    let scancode = match key_code {
        KeyCode::ShiftLeft => (false, 0x2A),
        KeyCode::ShiftRight => (false, 0x36),
        KeyCode::ControlLeft => (false, 0x1D),
        KeyCode::ControlRight => (true, 0x1D),
        KeyCode::AltLeft => (false, 0x38),
        KeyCode::AltRight => (true, 0x38),
        KeyCode::SuperLeft => (true, 0x5B),
        KeyCode::SuperRight => (true, 0x5C),
        KeyCode::Escape => (false, 0x01),
        KeyCode::Digit1 => (false, 0x02),
        KeyCode::Digit2 => (false, 0x03),
        KeyCode::Digit3 => (false, 0x04),
        KeyCode::Digit4 => (false, 0x05),
        KeyCode::Digit5 => (false, 0x06),
        KeyCode::Digit6 => (false, 0x07),
        KeyCode::Digit7 => (false, 0x08),
        KeyCode::Digit8 => (false, 0x09),
        KeyCode::Digit9 => (false, 0x0A),
        KeyCode::Digit0 => (false, 0x0B),
        KeyCode::Minus => (false, 0x0C),
        KeyCode::Equal => (false, 0x0D),
        KeyCode::Backspace => (false, 0x0E),
        KeyCode::Tab => (false, 0x0F),
        KeyCode::KeyQ => (false, 0x10),
        KeyCode::KeyW => (false, 0x11),
        KeyCode::KeyE => (false, 0x12),
        KeyCode::KeyR => (false, 0x13),
        KeyCode::KeyT => (false, 0x14),
        KeyCode::KeyY => (false, 0x15),
        KeyCode::KeyU => (false, 0x16),
        KeyCode::KeyI => (false, 0x17),
        KeyCode::KeyO => (false, 0x18),
        KeyCode::KeyP => (false, 0x19),
        KeyCode::BracketLeft => (false, 0x1A),
        KeyCode::BracketRight => (false, 0x1B),
        KeyCode::Enter => (false, 0x1C),
        KeyCode::KeyA => (false, 0x1E),
        KeyCode::KeyS => (false, 0x1F),
        KeyCode::KeyD => (false, 0x20),
        KeyCode::KeyF => (false, 0x21),
        KeyCode::KeyG => (false, 0x22),
        KeyCode::KeyH => (false, 0x23),
        KeyCode::KeyJ => (false, 0x24),
        KeyCode::KeyK => (false, 0x25),
        KeyCode::KeyL => (false, 0x26),
        KeyCode::Semicolon => (false, 0x27),
        KeyCode::Quote => (false, 0x28),
        KeyCode::Backquote => (false, 0x29),
        KeyCode::Backslash => (false, 0x2B),
        KeyCode::KeyZ => (false, 0x2C),
        KeyCode::KeyX => (false, 0x2D),
        KeyCode::KeyC => (false, 0x2E),
        KeyCode::KeyV => (false, 0x2F),
        KeyCode::KeyB => (false, 0x30),
        KeyCode::KeyN => (false, 0x31),
        KeyCode::KeyM => (false, 0x32),
        KeyCode::Comma => (false, 0x33),
        KeyCode::Period => (false, 0x34),
        KeyCode::Slash => (false, 0x35),
        KeyCode::NumpadMultiply => (false, 0x37),
        KeyCode::Space => (false, 0x39),
        KeyCode::CapsLock => (false, 0x3A),
        KeyCode::F1 => (false, 0x3B),
        KeyCode::F2 => (false, 0x3C),
        KeyCode::F3 => (false, 0x3D),
        KeyCode::F4 => (false, 0x3E),
        KeyCode::F5 => (false, 0x3F),
        KeyCode::F6 => (false, 0x40),
        KeyCode::F7 => (false, 0x41),
        KeyCode::F8 => (false, 0x42),
        KeyCode::F9 => (false, 0x43),
        KeyCode::F10 => (false, 0x44),
        KeyCode::NumLock => (false, 0x45),
        KeyCode::ScrollLock => (false, 0x46),
        KeyCode::Numpad7 => (false, 0x47),
        KeyCode::Numpad8 => (false, 0x48),
        KeyCode::Numpad9 => (false, 0x49),
        KeyCode::NumpadSubtract => (false, 0x4A),
        KeyCode::Numpad4 => (false, 0x4B),
        KeyCode::Numpad5 => (false, 0x4C),
        KeyCode::Numpad6 => (false, 0x4D),
        KeyCode::NumpadAdd => (false, 0x4E),
        KeyCode::Numpad1 => (false, 0x4F),
        KeyCode::Numpad2 => (false, 0x50),
        KeyCode::Numpad3 => (false, 0x51),
        KeyCode::Numpad0 => (false, 0x52),
        KeyCode::NumpadDecimal => (false, 0x53),
        KeyCode::IntlBackslash => (false, 0x56),
        KeyCode::F11 => (false, 0x57),
        KeyCode::F12 => (false, 0x58),
        KeyCode::NumpadEqual => (false, 0x59),
        KeyCode::F13 => (false, 0x64),
        KeyCode::F14 => (false, 0x65),
        KeyCode::F15 => (false, 0x66),
        KeyCode::F16 => (false, 0x67),
        KeyCode::F17 => (false, 0x68),
        KeyCode::F18 => (false, 0x69),
        KeyCode::F19 => (false, 0x6A),
        KeyCode::F20 => (false, 0x6B),
        KeyCode::F21 => (false, 0x6C),
        KeyCode::F22 => (false, 0x6D),
        KeyCode::F23 => (false, 0x6E),
        KeyCode::KanaMode => (false, 0x70),
        // Windows delegates these to winit because Korean layouts use E0F1/E0F2.
        // Other platforms use the standard PC/AT set-1 forms.
        KeyCode::Lang2 => (false, 0x71),
        KeyCode::Lang1 => (false, 0x72),
        KeyCode::IntlRo => (false, 0x73),
        KeyCode::F24 => (false, 0x76),
        KeyCode::Lang4 => (false, 0x77),
        KeyCode::Lang3 => (false, 0x78),
        KeyCode::Convert => (false, 0x79),
        KeyCode::NonConvert => (false, 0x7B),
        KeyCode::IntlYen => (false, 0x7D),
        KeyCode::NumpadComma => (false, 0x7E),
        KeyCode::Undo => (true, 0x08),
        KeyCode::Paste => (true, 0x0A),
        KeyCode::MediaTrackPrevious => (true, 0x10),
        KeyCode::MediaTrackNext => (true, 0x19),
        KeyCode::NumpadEnter => (true, 0x1C),
        KeyCode::Cut => (true, 0x17),
        KeyCode::Copy => (true, 0x18),
        KeyCode::AudioVolumeMute => (true, 0x20),
        KeyCode::LaunchApp2 => (true, 0x21),
        KeyCode::MediaPlayPause => (true, 0x22),
        KeyCode::MediaStop => (true, 0x24),
        KeyCode::Eject => (true, 0x2C),
        KeyCode::AudioVolumeDown => (true, 0x2E),
        KeyCode::AudioVolumeUp => (true, 0x30),
        KeyCode::BrowserHome => (true, 0x32),
        KeyCode::NumpadDivide => (true, 0x35),
        KeyCode::Help => (true, 0x3B),
        KeyCode::Home => (true, 0x47),
        KeyCode::ArrowUp => (true, 0x48),
        KeyCode::PageUp => (true, 0x49),
        KeyCode::ArrowLeft => (true, 0x4B),
        KeyCode::ArrowRight => (true, 0x4D),
        KeyCode::End => (true, 0x4F),
        KeyCode::ArrowDown => (true, 0x50),
        KeyCode::PageDown => (true, 0x51),
        KeyCode::Insert => (true, 0x52),
        KeyCode::Delete => (true, 0x53),
        KeyCode::ContextMenu => (true, 0x5D),
        KeyCode::Power => (true, 0x5E),
        KeyCode::Sleep => (true, 0x5F),
        KeyCode::WakeUp => (true, 0x63),
        KeyCode::BrowserSearch => (true, 0x65),
        KeyCode::BrowserFavorites => (true, 0x66),
        KeyCode::BrowserRefresh => (true, 0x67),
        KeyCode::BrowserStop => (true, 0x68),
        KeyCode::BrowserForward => (true, 0x69),
        KeyCode::BrowserBack => (true, 0x6A),
        KeyCode::LaunchApp1 => (true, 0x6B),
        KeyCode::LaunchMail => (true, 0x6C),
        KeyCode::MediaSelect => (true, 0x6D),
        KeyCode::PrintScreen => (true, 0x37),
        _ => return None,
    };

    Some(Scancode::from_u8(scancode.0, scancode.1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keypad_and_menu_keys_use_extended_set_one_codes() {
        for (key, code) in [
            (KeyCode::NumpadEnter, 0x1C),
            (KeyCode::NumpadDivide, 0x35),
            (KeyCode::ContextMenu, 0x5D),
        ] {
            assert_eq!(map_key_code(key), Some((Scancode::from_u8(true, code), false)));
        }
    }

    #[test]
    fn keypad_enter_and_divide_are_distinct_from_main_keyboard_keys() {
        assert_eq!(
            map_key_code(KeyCode::Enter),
            Some((Scancode::from_u8(false, 0x1C), false))
        );
        assert_eq!(
            map_key_code(KeyCode::Slash),
            Some((Scancode::from_u8(false, 0x35), false))
        );
        assert_ne!(map_key_code(KeyCode::Enter), map_key_code(KeyCode::NumpadEnter));
        assert_ne!(map_key_code(KeyCode::Slash), map_key_code(KeyCode::NumpadDivide));
    }

    #[test]
    fn physical_modifiers_preserve_left_and_right_identity() {
        for (key, extended, code) in [
            (KeyCode::ShiftLeft, false, 0x2A),
            (KeyCode::ShiftRight, false, 0x36),
            (KeyCode::ControlLeft, false, 0x1D),
            (KeyCode::ControlRight, true, 0x1D),
            (KeyCode::AltLeft, false, 0x38),
            (KeyCode::AltRight, true, 0x38),
            (KeyCode::SuperLeft, true, 0x5B),
            (KeyCode::SuperRight, true, 0x5C),
        ] {
            assert_eq!(map_key_code(key), Some((Scancode::from_u8(extended, code), false)));
        }
    }

    #[test]
    fn unsupported_keys_do_not_fall_back_to_native_platform_codes() {
        assert_eq!(map_key_code(KeyCode::Pause), None);
        assert_eq!(map_key_code(KeyCode::Fn), None);
    }
}

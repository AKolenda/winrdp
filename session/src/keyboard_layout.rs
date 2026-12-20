//! Resolve the active XKB group once for the RDP client core data.
//! An unknown layout leaves Windows in control of the user's default.

#[cfg(all(target_os = "linux", feature = "wayland"))]
mod wayland;

pub(crate) fn parse(value: &str) -> Result<u32, &'static str> {
    let hex = value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
        .unwrap_or(value);
    if hex.is_empty() || hex.len() > 8 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("use a hexadecimal Windows keyboard layout such as 00000407");
    }
    u32::from_str_radix(hex, 16).map_err(|_| "invalid keyboard layout")
}

pub(crate) fn detect(_event_loop: &winit::event_loop::EventLoop<crate::app::SessionEvent>) -> Option<u32> {
    #[cfg(all(target_os = "linux", feature = "x11"))]
    {
        use winit::platform::x11::EventLoopExtX11 as _;
        if _event_loop.is_x11()
            && let Some(layout) = active_x11_layout()
        {
            return Some(layout);
        }
    }
    // A Wayland session need not have an X server, and Xwayland's group
    // can differ from the compositor's. Use explicit XKB settings if present.
    if let Ok(names) = std::env::var("XKB_DEFAULT_LAYOUT") {
        let variants = std::env::var("XKB_DEFAULT_VARIANT").unwrap_or_default();
        return resolve(&names, &variants, 0);
    }
    #[cfg(all(target_os = "linux", feature = "wayland"))]
    {
        use winit::platform::wayland::EventLoopExtWayland as _;
        if _event_loop.is_wayland() {
            return wayland::detect();
        }
    }
    None
}

#[cfg(all(target_os = "linux", feature = "x11"))]
fn active_x11_layout() -> Option<u32> {
    use x11rb::connection::Connection as _;
    use x11rb::protocol::xkb::{ConnectionExt as _, ID};
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _};
    let (connection, screen) = x11rb::connect(None).ok()?;
    let root = connection.setup().roots.get(screen)?.root;
    let extension = connection.xkb_use_extension(1, 0).ok()?;
    let atom = connection
        .intern_atom(true, b"_XKB_RULES_NAMES")
        .ok()?
        .reply()
        .ok()?
        .atom;
    if atom == x11rb::NONE || !extension.reply().ok()?.supported {
        return None;
    }
    let state = connection.xkb_get_state(ID::USE_CORE_KBD.into()).ok()?;
    let property = connection
        .get_property(false, root, atom, AtomEnum::STRING, 0, 1024)
        .ok()?;
    let group = usize::from(u8::from(state.reply().ok()?.group));
    let property = property.reply().ok()?;
    if property.bytes_after != 0 || property.format != 8 {
        return None;
    }
    let mut names = std::str::from_utf8(&property.value).ok()?.split('\0');
    let layouts = names.nth(2)?;
    resolve(layouts, names.next().unwrap_or_default(), group)
}

// Windows keyboard identifiers, including variants that change letter positions.
// https://learn.microsoft.com/windows-hardware/manufacture/desktop/windows-language-pack-default-values
fn resolve(names: &str, variants: &str, group: usize) -> Option<u32> {
    let name = names.split(',').nth(group)?;
    let variant = variants.split(',').nth(group).unwrap_or_default();
    Some(match (name, variant) {
        ("us", "dvorak") => 0x0001_0409,
        ("us", "intl" | "altgr-intl") => 0x0002_0409,
        ("gb", "extd") => 0x0452,
        ("ch", "fr" | "fr_nodeadkeys") => 0x100c,
        ("cz", "qwerty") => 0x0001_0405,
        ("sk", "qwerty") => 0x0001_041b,
        ("rs", "latin") => 0x081a,
        ("ba", "us") => 0x0409,
        ("tr", "f") => 0x0001_041f,
        ("ro", "std") => 0x0001_0418,
        ("ro", "winkeys") => 0x0418,
        ("ca", "fr") => 0x1009,
        (_, "" | "basic" | "nodeadkeys") => match name {
            "us" => 0x0409,
            "gb" => 0x0809,
            "ba" | "hr" => 0x041a,
            "si" => 0x0424,
            "rs" => 0x0c1a,
            "de" | "at" => 0x0407,
            "ch" => 0x0807,
            "fr" => 0x040c,
            "be" => 0x080c,
            "nl" => 0x0413,
            "it" => 0x0410,
            "es" => 0x040a,
            "latam" => 0x080a,
            "pt" => 0x0816,
            "br" => 0x0001_0416,
            "dk" => 0x0406,
            "no" => 0x0414,
            "se" => 0x041d,
            "fi" => 0x040b,
            "pl" => 0x0415,
            "cz" => 0x0405,
            "sk" => 0x041b,
            "hu" => 0x040e,
            "tr" => 0x041f,
            "gr" => 0x0408,
            "ru" => 0x0419,
            "ua" => 0x0422,
            "il" => 0x040d,
            "ara" => 0x0401,
            "jp" => 0x0411,
            "kr" => 0x0412,
            _ => return None,
        },
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_variant_belongs_to_the_active_group() {
        assert_eq!(resolve("us,de,hr", "intl,nodeadkeys,", 0), Some(0x0002_0409));
        assert_eq!(resolve("us,de,hr", "intl,nodeadkeys,", 1), Some(0x0407));
        assert_eq!(resolve("us,de,hr", "intl,nodeadkeys,", 2), Some(0x041a));
        assert_eq!(resolve("us", "colemak", 0), None);
        assert_eq!(resolve("us", "", 1), None);
        assert_eq!(resolve("custom", "", 0), None);
    }

    #[test]
    fn layout_ids_are_hex_including_zero_and_leading_zeroes() {
        assert_eq!(parse("0000041A"), Ok(0x041a));
        assert_eq!(parse("0x10409"), Ok(0x0001_0409));
        assert_eq!(parse("0"), Ok(0));
        for invalid in ["0x", "+1", "not-a-layout", "100000000"] {
            assert!(parse(invalid).is_err());
        }
    }

    #[cfg(all(target_os = "linux", feature = "x11"))]
    #[test]
    #[ignore = "requires a fresh Xvfb display with the default US layout"]
    fn reads_the_keyboard_from_the_x_server() {
        assert_eq!(active_x11_layout(), Some(0x0409));
    }
}

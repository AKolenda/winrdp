// SPDX-License-Identifier: AGPL-3.0-only
//! GNOME keeps the active input source in its MRU list, not the
//! deprecated "current" setting. Xwayland may report a different group.
use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use super::resolve;

const SCHEMA: &str = "org.gnome.desktop.input-sources";

pub(super) fn detect() -> Option<u32> {
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").ok()?;
    desktop
        .split(':')
        .any(|name| name.eq_ignore_ascii_case("GNOME") || name.eq_ignore_ascii_case("Zorin"))
        .then(gnome_keyboard)?
}

fn gnome_keyboard() -> Option<u32> {
    // Bound the launch cost if D-Bus or dconf is unavailable. The viewer
    // may hold credentials in its environment. Pass only the variables
    // needed to locate the user's settings and the desktop bus.
    let mut cmd = Command::new("/usr/bin/gsettings");
    cmd.env_clear().env("LC_ALL", "C");
    for key in [
        "HOME",
        "XDG_CONFIG_HOME",
        "XDG_DATA_DIRS",
        "XDG_RUNTIME_DIR",
        "DBUS_SESSION_BUS_ADDRESS",
        "DCONF_PROFILE",
        "GSETTINGS_BACKEND",
        "GSETTINGS_SCHEMA_DIR",
    ] {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    let mut child = cmd
        .args(["list-recursively", SCHEMA])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + Duration::from_millis(40);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return None;
                }
                break;
            }
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(1)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let mut text = String::new();
    child.stdout?.take(8192).read_to_string(&mut text).ok()?;
    gnome_layout(&text, || {
        debian_layout(&std::fs::read_to_string("/etc/default/keyboard").ok()?)
    })
}

// Restrict the parser to the simple identifiers we support. An IME,
// unsupported variant or ambiguous active group keeps the server default.
fn identifier(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"_+.-".contains(&b))
}

fn sources(value: &str) -> Option<Vec<(&str, &str)>> {
    if matches!(value, "@a(ss) []" | "[]") {
        return Some(vec![]);
    }
    value
        .strip_prefix("[('")?
        .strip_suffix("')]")?
        .split("'), ('")
        .map(|pair| {
            let (kind, id) = pair.split_once("', '")?;
            (identifier(kind) && identifier(id)).then_some((kind, id))
        })
        .collect()
}

fn gnome_layout(text: &str, system: impl FnOnce() -> Option<u32>) -> Option<u32> {
    let value = |key| {
        text.lines()
            .filter_map(|line| line.strip_prefix(SCHEMA)?.strip_prefix(' ')?.split_once(' '))
            .find_map(|(name, value)| (name == key).then_some(value))
    };
    let layouts = sources(value("sources")?)?;
    let (kind, id) = match layouts.as_slice() {
        [] => return system(),
        [only] => *only,
        _ if value("per-window")? == "false" => {
            let recent = *sources(value("mru-sources")?)?.first()?;
            layouts.contains(&recent).then_some(recent)?
        }
        _ => return None,
    };
    if kind != "xkb" {
        return None;
    }
    let (name, variant) = id.split_once('+').unwrap_or((id, ""));
    resolve(name, variant, 0)
}

// Debian's file is shell syntax. Read simple assignments as data only.
fn debian_layout(text: &str) -> Option<u32> {
    let mut layout = None;
    let mut variant = None;
    for (key, value) in text.lines().filter_map(|line| line.trim().split_once('=')) {
        let slot = match key.trim() {
            "XKBLAYOUT" => &mut layout,
            "XKBVARIANT" => &mut variant,
            _ => continue,
        };
        let value = value.trim();
        let value = match value.chars().next() {
            Some(q @ ('"' | '\'')) => value.strip_prefix(q)?.strip_suffix(q)?,
            _ => value,
        };
        if (!value.is_empty() && !identifier(value)) || slot.replace(value).is_some() {
            return None;
        }
    }
    resolve(layout?, variant.unwrap_or_default(), 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gnome_recent_source_must_belong_to_the_active_list() {
        let desktop = |sources: &str, recent: &str, per_window: bool| {
            let schema = "org.gnome.desktop.input-sources";
            let settings = format!(
                "{schema} current uint32 0\n{schema} mru-sources {recent}\n{schema} per-window {per_window}\n{schema} sources {sources}\n"
            );
            gnome_layout(&settings, || Some(0x0407))
        };
        let two = "[('xkb', 'us'), ('xkb', 'hr')]";
        let recent = "[('xkb', 'hr'), ('xkb', 'us')]";
        assert_eq!(desktop(two, recent, false), Some(0x041a));
        assert_eq!(desktop(two, recent, true), None);
        assert_eq!(desktop(two, "[('xkb', 'fr')]", false), None);
        assert_eq!(desktop(two, "@a(ss) []", false), None);
        assert_eq!(desktop("[('xkb', 'us+intl')]", recent, true), Some(0x0002_0409));
        assert_eq!(
            desktop("[('ibus', 'mozc-jp'), ('xkb', 'us')]", "[('ibus', 'mozc-jp')]", false),
            None
        );
        assert_eq!(desktop("[('xkb', 'us+colemak')]", recent, false), None);
        assert_eq!(desktop("[('xkb', 'us,hr')]", recent, false), None);
        assert_eq!(desktop("@a(ss) []", recent, false), Some(0x0407));
        assert_eq!(desktop("malformed", recent, false), None);
    }

    #[test]
    fn debian_keyboard_file_is_data_and_requires_a_single_layout() {
        assert_eq!(
            debian_layout("# keyboard\nXKBLAYOUT=\"ba\"\nXKBVARIANT=\"\"\n"),
            Some(0x041a)
        );
        assert_eq!(debian_layout("XKBLAYOUT=us\nXKBVARIANT='dvorak'\n"), Some(0x0001_0409));
        assert_eq!(debian_layout("XKBLAYOUT=us,de\nXKBVARIANT=,nodeadkeys"), None);
        assert_eq!(debian_layout("XKBLAYOUT=$(echo us)"), None);
        assert_eq!(debian_layout("XKBLAYOUT=us\nXKBVARIANT=,intl"), None);
        assert_eq!(debian_layout("XKBLAYOUT='hr\""), None);
    }

    #[test]
    #[ignore = "requires a private GNOME profile with US and Croatian sources and Croatian most recent"]
    fn reads_the_recent_keyboard_from_gsettings() {
        assert_eq!(gnome_keyboard(), Some(0x041a));
    }
}

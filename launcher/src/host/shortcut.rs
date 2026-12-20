// SPDX-License-Identifier: AGPL-3.0-only
//! Windows handles authentication. Device access must be requested separately.
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use super::{Status, Target};

pub fn save_shortcut(status: &Status, target: Target, microphone: bool) -> Result<PathBuf, String> {
    let endpoint = status.endpoint(target).ok_or("No active RDP address.")?;
    if microphone && !status.offers_microphone(target) {
        return Err("This desktop does not offer microphone sharing.".into());
    }
    let folder = super::sh("xdg-user-dir", &["DOWNLOAD"])
        .ok()
        .map(|v| PathBuf::from(v.trim()))
        .filter(|p| p.is_absolute() && p.is_dir())
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
        .ok_or("Could not find your Downloads folder.")?;
    write(&folder, target, &endpoint, microphone).map_err(|_| "Could not save the Windows shortcut.".into())
}

fn write(folder: &Path, target: Target, endpoint: &str, microphone: bool) -> std::io::Result<PathBuf> {
    if endpoint.is_empty()
        || !endpoint
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b".-:".contains(&c))
    {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    let title = match (target, microphone) {
        (Target::Desktop, false) => "Shared desktop",
        (Target::Desktop, true) => "Shared desktop with microphone",
        (Target::Login, false) => "Remote login",
        (Target::Login, true) => return Err(std::io::ErrorKind::InvalidInput.into()),
    };
    let audio = if microphone { "audiocapturemode:i:1\r\n" } else { "" };
    for n in 1..=100 {
        let file = if n == 1 {
            format!("{title}.rdp")
        } else {
            format!("{title} ({n}).rdp")
        };
        let path = folder.join(file);
        let mut out = match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
        {
            Ok(out) => out,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        };
        if let Err(error) = write!(out, "full address:s:{endpoint}\r\n{audio}").and_then(|()| out.sync_all()) {
            let _ = std::fs::remove_file(&path);
            return Err(error);
        }
        return Ok(path);
    }
    Err(std::io::ErrorKind::AlreadyExists.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcuts_only_contain_the_destination_and_never_overwrite() {
        let dir = tempfile::tempdir().unwrap();
        let first = write(dir.path(), Target::Desktop, "192.168.1.29:3390", false).unwrap();
        let second = write(dir.path(), Target::Desktop, "other", false).unwrap();
        assert_ne!(first, second);
        assert_eq!(
            std::fs::read_to_string(first).unwrap(),
            "full address:s:192.168.1.29:3390\r\n"
        );
        assert!(write(dir.path(), Target::Login, "host\r\nredirectdrives:i:1", false).is_err());
    }

    #[test]
    fn microphone_shortcut_is_explicit_and_for_a_shared_desktop_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let file = write(dir.path(), Target::Desktop, "desktop:3390", true).unwrap();
        assert!(file.ends_with("Shared desktop with microphone.rdp"));
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(
            std::fs::read_to_string(file).unwrap(),
            "full address:s:desktop:3390\r\naudiocapturemode:i:1\r\n"
        );
        assert!(write(dir.path(), Target::Login, "desktop", true).is_err());
        assert!(write(dir.path(), Target::Desktop, "desktop\nredirectclipboard:i:1", true).is_err());
    }
}

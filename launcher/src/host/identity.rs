// SPDX-License-Identifier: AGPL-3.0-only
//! A fresh GNOME profile has neither a TLS certificate nor a private key.
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};

pub(super) struct Identity {
    pub dir: tempfile::TempDir,
}

impl Identity {
    pub fn new() -> Result<Self, String> {
        Self::create(None)
    }

    pub fn persistent() -> Result<Self, String> {
        use std::path::PathBuf;
        let root = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
            .filter(|p| p.is_absolute())
            .ok_or("Could not locate your GNOME data folder.")?
            .join("gnome-remote-desktop");
        std::fs::create_dir_all(&root).map_err(|_| "Could not prepare your GNOME data folder.")?;
        Self::create(Some(&root))
    }

    fn create(folder: Option<&std::path::Path>) -> Result<Self, String> {
        let mut builder = tempfile::Builder::new();
        builder
            .prefix("winrdp-host-")
            .permissions(std::fs::Permissions::from_mode(0o700));
        let dir = match folder {
            Some(path) => builder.tempdir_in(path),
            None => builder.tempdir(),
        }
        .map_err(|_| "Could not prepare a private certificate directory.")?;
        let name = super::machine_name().unwrap_or_else(|| "desktop".to_owned());
        let mut names = format!("subjectAltName=DNS:{name},DNS:{name}.local");
        // Do not publish the full inventory of local adapters to peers.
        if let Some(ip) = super::local_addresses().0 {
            names.push_str(&format!(",IP:{ip}"));
        }
        let result = Command::new("timeout")
            .current_dir(dir.path())
            .args([
                "20",
                "/usr/bin/openssl",
                "req",
                "-x509",
                "-newkey",
                "rsa:3072",
                "-sha256",
                "-nodes",
                "-days",
                "730",
                "-subj",
                &format!("/CN={name}"),
                "-addext",
                &names,
                "-addext",
                "extendedKeyUsage=serverAuth",
                "-addext",
                "basicConstraints=critical,CA:FALSE",
                "-keyout",
                "rdp.key",
                "-out",
                "rdp.crt",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        if !result.is_ok_and(|code| code.success()) {
            return Err("Could not create the Remote Desktop certificate. Check that OpenSSL is installed.".into());
        }
        Ok(Self { dir })
    }
}

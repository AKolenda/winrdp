// SPDX-License-Identifier: AGPL-3.0-only
//! GNOME 43 predates the RDP server bus API. GNOME 48 keeps the
//! listener there but moves the user's settings back to grdctl.
use std::process::{Command, Stdio};
use std::time::Duration;
use zeroize::Zeroizing;

use super::{Listener, SERVICE, SignIn, generated_password, sh, sh_input, status_field};

/// Before GNOME exported listener state, checking a configured port could
/// return a different service, e.g. xrdp. Check the owning PID as well.
pub(super) fn listener(view_only: bool, certificate: Option<&str>) -> Option<Listener> {
    let pid = sh("systemctl", &["--user", "show", SERVICE, "-p", "MainPID", "--value"])
        .ok()?
        .trim()
        .parse::<u32>()
        .ok()?;
    if pid == 0 {
        return None;
    }
    let sockets = sh("ss", &["-Hlnpt", "sport = :3389"]).ok()?;
    sockets.contains(&format!(",pid={pid},")).then(|| Listener {
        port: 3389,
        fingerprint: certificate.and_then(configured_fingerprint).unwrap_or_default(),
        view_only,
    })
}

/// GNOME 43 does not publish the live fingerprint. Read the configured
/// certificate without touching the private key or prompting the keyring.
fn configured_fingerprint(setting: &str) -> Option<String> {
    let path = setting.strip_prefix('\'')?.strip_suffix('\'')?;
    if !path.starts_with('/') || path.contains(['\\', '\'']) || !std::path::Path::new(path).is_file() {
        return None;
    }
    let result = sh("openssl", &["x509", "-in", path, "-noout", "-sha256", "-fingerprint"]).ok()?;
    let (_, fingerprint) = result.trim().split_once('=')?;
    parse_fingerprint(fingerprint)
}

fn parse_fingerprint(text: &str) -> Option<String> {
    (text.len() == 95
        && text
            .split(':')
            .all(|byte| byte.len() == 2 && byte.bytes().all(|c| c.is_ascii_hexdigit())))
    .then(|| text.to_ascii_uppercase())
}

pub(super) fn wait_for_listener() -> Result<(), String> {
    let start = std::time::Instant::now();
    while start.elapsed() < Duration::from_secs(25) {
        if listener(false, None).is_some() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    Err("GNOME did not confirm its RDP port. Check the service and the iproute2 package.".into())
}

/// Capture directly into a zeroizing buffer. Ignore the separate VNC section.
pub(super) fn sign_in() -> Result<SignIn, String> {
    let error = "Could not read the Windows sign-in. Check Remote Desktop in GNOME Settings.";
    let output = Command::new("timeout")
        .args(["30", "grdctl", "status", "--show-credentials"])
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|_| error)?;
    let bytes = Zeroizing::new(output.stdout);
    if !output.status.success() {
        return Err(error.into());
    }
    std::str::from_utf8(&bytes)
        .ok()
        .and_then(parse_sign_in)
        .ok_or_else(|| error.to_owned())
}

fn parse_sign_in(text: &str) -> Option<SignIn> {
    let (_, rdp) = text.split_once("RDP:\n")?;
    let mut lines = rdp.lines().take_while(|line| line.starts_with('\t'));
    let user = lines.find_map(|line| line.strip_prefix("\tUsername: "))?;
    let password = lines.next()?.strip_prefix("\tPassword: ")?;
    if [user, password]
        .iter()
        .any(|v| v.is_empty() || matches!(*v, "(null)" | "(hidden)" | "(empty)"))
    {
        return None;
    }
    Some(SignIn {
        user: user.into(),
        password: Zeroizing::new(password.into()),
    })
}

pub(super) fn ensure_identity(text: &str) -> Result<(), String> {
    let present = |field| status_field(text, field).is_some_and(|p| !matches!(p, "" | "(null)" | "(none)"));
    match (present("TLS certificate:"), present("TLS key:")) {
        (true, true) => return Ok(()),
        (false, false) if text.contains("TLS certificate:") && text.contains("TLS key:") => {}
        _ => return Err("Check the existing Remote Desktop certificate and key in GNOME Settings.".into()),
    }
    let identity = super::identity::Identity::persistent()?;
    let dir = identity
        .dir
        .path()
        .to_str()
        .ok_or("The certificate folder must use UTF-8.")?;
    sh("grdctl", &["rdp", "set-tls-key", &format!("{dir}/rdp.key")])?;
    if let Err(error) = sh("grdctl", &["rdp", "set-tls-cert", &format!("{dir}/rdp.crt")]) {
        let _ = sh("gsettings", &["reset", super::SCHEMA, "tls-key"]);
        return Err(error);
    }
    // grdctl stores the paths, so keep the private directory across restarts.
    let _ = identity.dir.keep();
    Ok(())
}

pub(super) fn store(user: &str, password: &str) -> Result<(), String> {
    let automatic;
    let password = if password.is_empty() {
        automatic = generated_password()?;
        automatic.as_str()
    } else {
        password
    };
    if super::split_configuration() {
        // GNOME 48 accepts the password on stdin.
        sh_input("grdctl", &["rdp", "set-credentials", user], password)
            .map_err(|_| "Unlock your login keyring and try again.".to_owned())?;
    } else {
        store_legacy(user, password)?;
    }
    let saved = sign_in()?;
    if saved.user != user || saved.password.as_str() != password {
        return Err("GNOME did not save the new sign-in. Check Remote Desktop in GNOME Settings.".into());
    }
    Ok(())
}

// GNOME 43 accepts a password only on the command line. Create the same
// libsecret item as GNOME Settings, with replacement explicitly disabled.
fn store_legacy(user: &str, password: &str) -> Result<(), String> {
    let error = "Set a sharing password in GNOME Settings, then refresh.";
    let secret = variant(user, password).ok_or(error)?;
    let store = async {
        let service = oo7::dbus::Service::new().await.ok()?;
        let collection = service.default_collection().await.ok()?;
        let attrs = [("xdg:schema", "org.gnome.RemoteDesktop.RdpCredentials")];
        if !collection.search_items(&attrs).await.ok()?.is_empty() {
            return None;
        }
        collection
            .create_item(
                "GNOME Remote Desktop RDP credentials",
                &attrs,
                oo7::Secret::text(secret.as_str()),
                false,
                None,
            )
            .await
            .ok()?;
        Some(())
    };
    // The launcher always invokes this on its blocking pool.
    tokio::runtime::Handle::try_current()
        .map_err(|_| error)?
        .block_on(async { tokio::time::timeout(Duration::from_secs(30), store).await })
        .ok()
        .flatten()
        .ok_or_else(|| error.to_owned())
}

/// A GVariant dictionary of variant strings (a{sv}). JSON quoting is a
/// subset of the GVariant double-quoted string syntax for printable text.
fn variant(user: &str, password: &str) -> Option<Zeroizing<String>> {
    if user.chars().chain(password.chars()).any(char::is_control) {
        return None;
    }
    let user = serde_json::to_string(user).ok()?;
    let password = Zeroizing::new(serde_json::to_string(password).ok()?);
    Some(Zeroizing::new(format!(
        "{{'username': <{user}>, 'password': <{}>}}",
        password.as_str()
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_complete_configured_certificate_fingerprint_is_displayed() {
        let fingerprint = ["aB"; 32].join(":");
        assert_eq!(parse_fingerprint(&fingerprint), Some(["AB"; 32].join(":")));
        assert!(parse_fingerprint(&fingerprint[3..]).is_none());
        assert!(parse_fingerprint(&fingerprint.replace("aB", "00:")).is_none());
        assert!(parse_fingerprint(&fingerprint.replace('B', "G")).is_none());
        assert!(configured_fingerprint("'relative.crt'").is_none());
        assert!(configured_fingerprint("''").is_none());
    }

    #[test]
    fn reveal_is_scoped_to_rdp_and_preserves_whitespace() {
        let text = "RDP:\n\tStatus: enabled\n\tUsername: a b\n\tPassword:  pass  \nVNC:\n\tPassword: another";
        let result = parse_sign_in(text).unwrap();
        assert_eq!(result.user, "a b");
        assert_eq!(result.password.as_str(), " pass  ");
        assert!(parse_sign_in("RDP:\n\tUsername: test\nVNC:\n\tPassword: another").is_none());
        assert!(parse_sign_in("RDP:\n\tUsername: (hidden)\n\tPassword: (hidden)").is_none());
    }

    #[test]
    fn legacy_variant_escapes_both_fields() {
        let value = variant("demo's", "a\"b\\c").unwrap();
        assert_eq!(value.as_str(), r#"{'username': <"demo's">, 'password': <"a\"b\\c">}"#);
        assert!(variant("user", "a\nb").is_none());
    }
}

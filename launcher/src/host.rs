// SPDX-License-Identifier: AGPL-3.0-only
//! Configure GNOME's existing RDP services. Settings only reads their state
//! until the user opts in. Keep all process, keyring and bus work off the UI.
mod compat;
mod identity;
mod server;
mod shortcut;

use std::io::{Read, Write};
use std::net::{Ipv4Addr, UdpSocket};
use std::process::{Command, Stdio};
use zeroize::Zeroizing;

use server::Server;
pub use shortcut::save_shortcut;

const SERVICE: &str = "gnome-remote-desktop.service";
const SCHEMA: &str = "org.gnome.desktop.remote-desktop.rdp";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// The desktop of the current user, on the session bus.
    Desktop,
    /// The GDM login screen, on the system bus.
    Login,
}

#[derive(Clone)]
pub struct SignIn {
    pub user: String,
    pub password: Zeroizing<String>,
}

impl std::fmt::Debug for SignIn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SignIn(..)")
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Mirror,
    Extend,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Listener {
    pub port: u16,
    pub fingerprint: String,
    pub view_only: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    pub available: bool,
    /// Enabled in the user's preferences, even if startup has failed.
    pub sharing: bool,
    pub headless: bool,
    pub extend: bool,
    pub mirror_only: bool,
    pub credentials: bool,
    /// A locked or unavailable keyring must never look like a new profile.
    pub sign_in_error: Option<String>,
    pub desktop: Option<Listener>,
    pub supports_login: bool,
    pub login: Option<Listener>,
    pub address: Option<Ipv4Addr>,
    pub addresses: Vec<Ipv4Addr>,
    pub hostname: Option<String>,
}

impl Status {
    pub fn can_enable(&self) -> bool {
        self.available && !self.sharing && !self.headless && self.sign_in_error.is_none()
    }

    pub fn listener(&self, target: Target) -> Option<&Listener> {
        match target {
            Target::Desktop if self.mirror_only && self.extend => None,
            // The two bus replies are separate snapshots. Never offer the
            // desktop password or a shortcut for the port now owned by GDM.
            Target::Desktop => self
                .desktop
                .as_ref()
                .filter(|d| self.login.as_ref().is_none_or(|l| l.port != d.port)),
            Target::Login => self.login.as_ref(),
        }
    }

    pub fn endpoint(&self, target: Target) -> Option<String> {
        let port = self.listener(target)?.port;
        let host = self
            .address
            .map(|ip| ip.to_string())
            .or_else(|| self.hostname.clone())?;
        Some(if port == 3389 { host } else { format!("{host}:{port}") })
    }

    /// The older GNOME server on Debian 12 has playback only. Offer a
    /// microphone request for the newer desktop sharing service. Windows
    /// and the running server still negotiate access at connection time.
    pub fn offers_microphone(&self, target: Target) -> bool {
        target == Target::Desktop && self.supports_login && self.endpoint(target).is_some()
    }
}

// On Zorin 18.2 (Mutter 46.2) tearing down a virtual monitor after a
// resize ended the local Wayland session. Keep the signed-in user's
// screen intact. Remote Login uses a separate GNOME session.
fn zorin_18(release: &str) -> bool {
    let field = |key| {
        release.lines().find_map(|line| {
            let (name, value) = line.trim().split_once('=')?;
            (name == key).then(|| value.trim_matches(['"', '\'']))
        })
    };
    field("ID") == Some("zorin") && field("VERSION_ID").and_then(|v| v.split('.').next()) == Some("18")
}

fn mirror_only() -> bool {
    std::fs::read_to_string("/etc/os-release")
        .or_else(|_| std::fs::read_to_string("/usr/lib/os-release"))
        .is_ok_and(|s| zorin_18(&s))
}

// A route lookup selects the active adapter even on a machine with bridges.
// No datagram is sent. Only suggest addresses for the local network or VPN.
fn is_private_address(ip: Ipv4Addr) -> bool {
    ip.is_private() || matches!(ip.octets(), [100, 64..=127, ..])
}

fn route_address() -> Option<Ipv4Addr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    let std::net::IpAddr::V4(ip) = socket.local_addr().ok()?.ip() else {
        return None;
    };
    is_private_address(ip).then_some(ip)
}

// An isolated LAN may have no default route. Let the user choose between
// adapters instead of guessing which one reaches the other computer.
fn access_addresses(route: Option<Ipv4Addr>, list: &str) -> (Option<Ipv4Addr>, Vec<Ipv4Addr>) {
    let mut addresses: Vec<_> = list
        .split_whitespace()
        .filter_map(|item| item.parse::<Ipv4Addr>().ok())
        .chain(route)
        .filter(|&ip| is_private_address(ip))
        .collect();
    addresses.sort_unstable();
    addresses.dedup();
    let selected = match addresses.as_slice() {
        [only] => Some(*only),
        _ => route.filter(|ip| addresses.contains(ip)),
    };
    (selected, addresses)
}

fn local_addresses() -> (Option<Ipv4Addr>, Vec<Ipv4Addr>) {
    access_addresses(route_address(), &sh("hostname", &["-I"]).unwrap_or_default())
}

fn machine_name() -> Option<String> {
    let name = std::fs::read_to_string("/proc/sys/kernel/hostname").ok()?;
    let name = name.trim().split('.').next()?;
    (!name.is_empty()
        && name.len() <= 63
        && name != "localhost"
        && !name.starts_with('-')
        && !name.ends_with('-')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
    .then(|| name.to_owned())
}

fn generated_password() -> Result<Zeroizing<String>, String> {
    // Exactly 32 symbols so each choice consumes five unbiased random bits.
    const SYMBOLS: &[u8; 32] = b"abcdefghijkmnpqrstuvwxyz23456789";
    let mut bytes = Zeroizing::new([0_u8; 20]);
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut *bytes))
        .map_err(|_| "Could not generate a Windows sign-in.")?;
    let mut result = Zeroizing::new(String::with_capacity(23));
    for (i, byte) in bytes.iter().enumerate() {
        if i != 0 && i % 5 == 0 {
            result.push('-');
        }
        result.push(char::from(SYMBOLS[usize::from(byte & 31)]));
    }
    Ok(result)
}

/// One command with a timeout. Never involves a shell.
fn sh(program: &str, args: &[&str]) -> Result<String, String> {
    let output = Command::new("timeout")
        .arg("10")
        .arg(program)
        .env("LC_ALL", "C")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("{program}: {e}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }
    // Arguments and child diagnostics may contain a sharing password. Never surface them.
    else {
        Err(format!("{program} failed ({}).", output.status))
    }
}

/// Sends a single secret line over a private pipe. Neither the timeout wrapper nor
/// the child receives the secret in its command line, and child output is discarded.
fn sh_input(program: &str, args: &[&str], secret: &str) -> Result<(), String> {
    let mut child = Command::new("timeout")
        .arg("10")
        .arg(program)
        .env("LC_ALL", "C")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("{program}: {e}"))?;
    let sent = child
        .stdin
        .take()
        .ok_or_else(|| "Could not open the sharing password input.".to_owned())
        .and_then(|mut input| {
            input
                .write_all(secret.as_bytes())
                .and_then(|()| input.write_all(b"\n"))
                .map_err(|_| "Could not send the sharing password.".to_owned())
        });
    // Always reap the child, including when it rejects stdin. The timeout also
    // covers a keyring prompt or a child that stops reading.
    let status = child.wait().map_err(|e| format!("{program}: {e}"))?;
    sent?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{program} failed ({status})."))
    }
}
fn user_unit_active(unit: &str) -> bool {
    sh("systemctl", &["--user", "is-active", unit]).is_ok_and(|s| s.trim() == "active")
}

fn status_field<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines()
        .find_map(|line| line.trim().strip_prefix(key).map(str::trim))
}

fn credentials_present(text: &str) -> bool {
    ["Username:", "Password:"].into_iter().all(|key| {
        status_field(text, key)
            .is_some_and(|value| !value.is_empty() && !matches!(value, "(none)" | "(empty)" | "(null)"))
    })
}

fn enabled(text: &str) -> bool {
    matches!(status_field(text, "Status:"), Some("enabled"))
}

fn listener(target: Target) -> Option<Listener> {
    let state = Server::connect(target, false).ok()?.state().ok()?;
    if !state.enabled {
        return None;
    }
    Some(Listener {
        port: state.port?,
        fingerprint: state.fingerprint,
        view_only: state.view_only,
    })
}

fn split_configuration() -> bool {
    std::path::Path::new("/usr/share/dbus-1/system-services/org.gnome.RemoteDesktop.Configuration.service").is_file()
}

fn system_service_installed() -> bool {
    split_configuration()
        || std::path::Path::new("/usr/share/dbus-1/system-services/org.gnome.RemoteDesktop.service").is_file()
}

/// Reading settings must not activate a system service, request a
/// password or ask for administrator access. GNOME negotiates its live
/// port separately from the configured preference.
pub fn status() -> Status {
    let supports_login = system_service_installed();
    let (address, addresses) = local_addresses();
    let mut result = Status {
        supports_login,
        mirror_only: mirror_only(),
        address,
        addresses,
        hostname: machine_name(),
        ..Status::default()
    };
    if supports_login && sh("systemctl", &["is-active", SERVICE]).is_ok() {
        result.login = listener(Target::Login);
    }
    let Ok(prefs) = sh("gsettings", &["list-recursively", SCHEMA]) else {
        return result;
    };
    let value = |key| {
        prefs
            .lines()
            .filter_map(|line| line.strip_prefix(SCHEMA)?.trim_start().split_once(' '))
            .find_map(|(name, value)| (name == key).then_some(value))
    };
    result.available = value("enable").is_some() && std::path::Path::new("/usr/bin/grdctl").is_file();
    result.headless = user_unit_active("gnome-remote-desktop-headless.service");
    result.extend = value("screen-share-mode") == Some("'extend'");
    if result.available && !result.headless {
        match server::desktop_sign_in_exists() {
            Ok(present) => result.credentials = present,
            Err(error) => result.sign_in_error = Some(error),
        }
    }
    result.sharing = value("enable") == Some("true");
    if user_unit_active(SERVICE) {
        result.desktop = if supports_login {
            listener(Target::Desktop)
        } else if result.sharing {
            compat::listener(value("view-only") != Some("false"), value("tls-cert"))
        } else {
            None
        };
        result.sharing |= result.desktop.is_some();
    }
    result
}

fn validate_name_password(username: &str, password: &str) -> Result<(), String> {
    if username.contains(['\0', '\r', '\n']) || username.len() > 256 || username.trim().chars().count() < 2 {
        return Err("Use a sharing name of at least two characters without line breaks.".into());
    }
    if !password.is_empty()
        && (password.chars().count() < 8 || password.len() > 512 || password.contains(['\0', '\r', '\n']))
    {
        return Err(
            "Use a password of at least eight characters without line breaks, or leave it blank to generate one."
                .into(),
        );
    }
    Ok(())
}

pub fn sign_in(target: Target) -> Result<SignIn, String> {
    if target == Target::Desktop && (!system_service_installed() || split_configuration()) {
        return compat::sign_in();
    }
    Server::connect(target, true)?
        .credentials()?
        .ok_or_else(|| "GNOME did not return a sign-in. Check Remote Desktop in GNOME Settings.".into())
}

pub fn enable(username: &str, password: &str, mode: Mode) -> Result<(), String> {
    if !username.is_empty() || !password.is_empty() {
        validate_name_password(username, password)?;
    }
    if user_unit_active("gnome-remote-desktop-headless.service") {
        return Err("A separate headless desktop is running. Stop it before sharing the current screen.".into());
    }
    let existing = server::desktop_sign_in_exists()?;
    let text = sh("grdctl", &["status"])?;
    let provision = !credentials_present(&text);
    if provision {
        // A missing or partial record need not be a new profile.
        if existing
            || status_field(&text, "Username:") != Some("(empty)")
            || status_field(&text, "Password:") != Some("(empty)")
        {
            return Err("Check your sharing sign-in in GNOME Settings and unlock the login keyring.".into());
        }
        if username.is_empty() {
            return Err("Refresh and choose a sharing name before turning on access.".into());
        }
    }

    let active = user_unit_active(SERVICE);
    let configured = enabled(&text);
    let modern = system_service_installed();
    let bus_settings = modern && !split_configuration();
    let setup = || {
        if bus_settings {
            if !active {
                sh("systemctl", &["--user", "start", SERVICE])?;
            }
            let server = Server::connect(Target::Desktop, true)?;
            let state = server.state()?;
            if provision {
                server.ensure_sign_in(username.trim(), password, true)?;
            }
            server.ensure_identity(&state)?;
        } else {
            if provision {
                compat::store(username.trim(), password)?;
            }
            compat::ensure_identity(&text)?;
        }
        set_mode(mode)?;
        // For an existing sign-in keep the user's view-only preference.
        // New sharing profiles explicitly offer remote control.
        if provision {
            set_control(true)?;
        }
        sh("systemctl", &["--user", "enable", "--now", SERVICE])?;
        if bus_settings {
            Server::connect(Target::Desktop, true)?.switch(true)?;
        } else {
            sh("grdctl", &["rdp", "enable"])?;
            if modern {
                Server::connect(Target::Desktop, true)?.wait_for(true, None)?;
            } else {
                compat::wait_for_listener()?;
            }
        }
        Ok(())
    };
    let result = setup();
    if result.is_err() && !configured {
        let _ = sh("grdctl", &["rdp", "disable"]);
        if !active {
            let _ = sh("systemctl", &["--user", "stop", SERVICE]);
        }
    }
    result
}

pub fn set_mode(mode: Mode) -> Result<(), String> {
    let name = match mode {
        Mode::Extend if mirror_only() => {
            return Err("Use screen mirroring on Zorin 18 to avoid ending your desktop session.".into());
        }
        Mode::Extend => "extend",
        Mode::Mirror => "mirror-primary",
    };
    sh("gsettings", &["set", SCHEMA, "screen-share-mode", name]).map(drop)
}

pub fn set_control(allow: bool) -> Result<(), String> {
    let action = if allow { "disable-view-only" } else { "enable-view-only" };
    sh("grdctl", &["rdp", action]).map(drop)
}

pub fn disable() -> Result<(), String> {
    // Disable RDP in the preferences too. A later D-Bus activation must
    // not silently resume sharing.
    sh("grdctl", &["rdp", "disable"])?;
    // Some releases run VNC in the same process. Leave it alone.
    if !sh("gsettings", &["get", "org.gnome.desktop.remote-desktop.vnc", "enable"]).is_ok_and(|s| s.trim() == "true") {
        sh("systemctl", &["--user", "disable", "--now", SERVICE])?;
    }
    Ok(())
}

/// GDM login uses its own password and server identity. GNOME asks for
/// administrator approval on the system bus. The user service stays intact.
pub fn remote_login(on: bool, user: &str) -> Result<(), String> {
    let server = Server::connect(Target::Login, true)?;
    if !on {
        server.switch(false)?;
        return Ok(());
    }
    let state = server.configuration()?;
    if state.enabled && server.state().is_ok_and(|s| s.listening()) {
        return Ok(());
    }
    server.ensure_sign_in(user, "", !state.cert && !state.key && state.fingerprint.is_empty())?;
    server.ensure_identity(&state)?;
    if !split_configuration() && !sh("systemctl", &["is-enabled", SERVICE]).is_ok_and(|s| s.trim() == "enabled") {
        sh("systemctl", &["enable", SERVICE])
            .map_err(|_| "Administrator approval is needed to start Remote Login at boot.".to_owned())?;
    }
    let previous = if user_unit_active(SERVICE) {
        listener(Target::Desktop).map(|d| d.port)
    } else {
        None
    };
    let login = match server.switch(true) {
        Ok(login) => login,
        Err(error) => {
            if !state.enabled {
                let _ = server.switch(false);
            }
            return Err(error);
        }
    };
    if previous.is_some()
        && previous == login.port
        && let Ok(desktop) = Server::connect(Target::Desktop, false)
    {
        // Both services can briefly report the old port while GNOME
        // rebinds the user service. Wait for a distinct listening port.
        let _ = desktop.wait_for(true, login.port);
    }
    Ok(())
}

/// Opens GNOME's Remote Desktop settings, where sharing this desktop is switched on.
pub fn open_settings() -> Result<(), String> {
    let panel: &[&str] = if system_service_installed() {
        &["system", "remote-desktop"]
    } else {
        &["sharing"]
    };
    Command::new("gnome-control-center")
        .args(panel)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|mut child| {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        })
        .map_err(|_| "Could not open GNOME Settings. Look for Remote Desktop in Settings.".into())
}

#[cfg(test)]
mod tests {
    use super::{Mode, access_addresses, credentials_present, enable, sh, sh_input, zorin_18};

    const SECRET: &str = "dummy-secret-regression-test";

    #[test]
    fn the_virtual_monitor_workaround_is_specific_to_zorin_18() {
        assert!(zorin_18("VERSION_ID=\"18\"\nID=zorin\nUBUNTU_CODENAME=noble"));
        assert!(zorin_18("ID='zorin'\nVERSION_ID=18.2\n"));
        assert!(!zorin_18("ID=debian\nVERSION_ID=\"13\"\n"));
        assert!(!zorin_18("ID=zorin\nVERSION_ID=19"));
        assert!(!zorin_18("PRETTY_NAME=Zorin\nVERSION_ID=18\nID=derived"));
    }

    #[test]
    fn a_lan_without_a_default_route_needs_an_unambiguous_private_address() {
        let unique_address = |list| access_addresses(None, list).0;
        assert_eq!(
            unique_address("127.0.0.1 ::1 192.168.1.5 192.168.1.5"),
            Some([192, 168, 1, 5].into())
        );
        assert_eq!(unique_address("fe80::1 100.64.3.21"), Some([100, 64, 3, 21].into()));
        assert_eq!(unique_address("10.1.1.2 172.17.0.1"), None);
        assert_eq!(unique_address("127.0.0.1 100.128.1.1 169.254.0.1 198.51.100.2"), None);
    }

    #[test]
    fn a_private_default_route_still_offers_the_vpn_but_no_public_or_duplicate_addresses() {
        let lan = [192, 168, 1, 5].into();
        let vpn = [100, 74, 2, 7].into();
        assert_eq!(
            access_addresses(Some(lan), "100.74.2.7 192.168.1.5 192.168.1.5 198.51.100.6 ::1"),
            (Some(lan), vec![vpn, lan])
        );
        assert_eq!(access_addresses(Some(vpn), ""), (Some(vpn), vec![vpn]));
    }

    /// A command that fails after printing its argument, a stand-in for a password, to
    /// both of its outputs.
    fn failing_with_the_secret() -> String {
        let script = "printf '%s' \"$1\"; printf '%s' \"$1\" >&2; exit 7";
        sh("sh", &["-c", script, "sh", SECRET]).expect_err("the command fails")
    }

    #[test]
    fn a_failed_command_never_repeats_what_it_printed() {
        assert!(
            !failing_with_the_secret().contains(SECRET),
            "child output can carry a password"
        );
    }

    #[test]
    fn a_failed_command_never_repeats_its_arguments() {
        assert!(!failing_with_the_secret().contains("printf"));
    }

    #[test]
    fn a_failed_command_keeps_its_exit_status() {
        assert!(failing_with_the_secret().contains('7'));
    }

    #[test]
    fn a_successful_command_returns_its_output() {
        assert_eq!(sh("printf", &["%s", "ok"]), Ok("ok".to_owned()));
    }

    #[test]
    fn a_secret_arrives_on_stdin_without_becoming_an_argument() {
        let script = "IFS= read -r value; test \"$value\" = dummy-secret-regression-test && test \"$#\" = 0";
        assert_eq!(sh_input("sh", &["-c", script, "sh"], SECRET), Ok(()));
    }

    #[test]
    fn a_failed_stdin_command_does_not_repeat_its_secret() {
        let script = "IFS= read -r value; printf '%s' \"$value\"; printf '%s' \"$value\" >&2; exit 7";
        let error = sh_input("sh", &["-c", script, "sh"], SECRET).unwrap_err();
        assert!(!error.contains(SECRET));
        assert!(error.contains('7'));
    }

    #[test]
    fn sharing_credentials_cannot_inject_another_input_line() {
        for password in ["first\nsecond", "first\rsecond", "first\0second"] {
            assert!(enable("audit-user", password, Mode::Mirror).is_err());
        }
        for username in ["first\nsecond", "first\rsecond", "first\0second"] {
            assert!(enable(username, SECRET, Mode::Mirror).is_err());
        }
    }

    #[test]
    fn one_character_sharing_credentials_are_rejected() {
        assert!(enable("audit-user", "x", Mode::Mirror).is_err());
        assert!(enable(" a ", SECRET, Mode::Mirror).is_err());
    }

    #[test]
    fn empty_or_partial_sharing_credentials_are_not_treated_as_configured() {
        for missing in ["", "(none)", "(empty)", "(null)"] {
            assert!(!credentials_present(&format!(
                "RDP:\n\tUsername: {missing}\n\tPassword: (hidden)\n"
            )));
            assert!(!credentials_present(&format!(
                "RDP:\n\tUsername: (hidden)\n\tPassword: {missing}\n"
            )));
        }
        assert!(!credentials_present("RDP:\n\tUsername: (hidden)\n"));
        assert!(!credentials_present("RDP:\n\tPassword: (hidden)\n"));
        // GNOME 46.2 and current releases both mask configured values this way.
        assert!(credentials_present(
            "RDP:\n\tUsername: (hidden)\n\tPassword: (hidden)\n"
        ));
    }
}

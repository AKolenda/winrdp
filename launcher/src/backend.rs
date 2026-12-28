// SPDX-License-Identifier: AGPL-3.0-only
//! What the launcher does outside its window: the library file and the
//! `winrdp-session` processes. [`Demo`] keeps both in memory for tests and screenshots.
use std::collections::HashMap;
use std::fs;
use std::future::Future;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde::Deserialize;
use zeroize::Zeroizing;

pub use crate::library::Store;
use crate::library::{Library, Preferences, Profile, parse_resolution};
use crate::watch::{Process, STATUS_SUFFIX, Watch};

/// Transport a running session published: `{"transport":"udp","udpVersion":2,"label":"UDP v2"}`.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Transport {
    pub transport: String,
    #[serde(default)]
    pub udp_version: Option<u8>,
    pub label: String,
}
/// Why a session stopped, as it published before exiting:
/// `{"state":"failed","reason":"credentials","message":"...","detail":"..."}`.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Report {
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub detail: String,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Ended {
    pub session: String,
    pub code: Option<i32>,
    pub report: Option<Report>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Live {
    pub session: String,
    pub transport: Option<Transport>,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    pub ended: Vec<Ended>,
    pub live: Vec<Live>,
}

/// A remembered secret belongs to this account and endpoint, not just an editable row.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Credentials {
    pub profile_id: String,
    pub address: String,
    pub username: String,
}
impl From<&Profile> for Credentials {
    fn from(profile: &Profile) -> Self {
        Self {
            profile_id: profile.id.clone(),
            address: profile.address.clone(),
            username: profile.username.clone(),
        }
    }
}
impl Credentials {
    /// Sign-in can finish after another launcher renamed, edited or removed
    /// the computer. Update only the matching account's timestamp.
    fn stamp(&self, library: &mut Library) -> bool {
        let Some(profile) = library.computers.iter_mut().find(|p| p.id == self.profile_id) else {
            return false;
        };
        if profile.address != self.address || profile.username != self.username {
            return false;
        }
        profile.last_connected = crate::library::now_iso();
        true
    }
}

/// Owned requests can wait on the desktop keyring without borrowing the UI or blocking it.
pub type CredentialFuture<T> = Pin<Box<dyn Future<Output = Result<T, String>> + Send>>;

pub trait Backend {
    fn load(&mut self) -> Result<Library, String>;
    fn record_connection(&mut self, account: &Credentials) -> Result<Library, String>;
    /// Saves a computer and returns the new library with the identifier it was saved under.
    fn save_profile(&mut self, profile: Profile) -> Result<(Library, String), String>;
    fn delete_profile(&mut self, id: &str) -> Result<Library, String>;
    fn save_preferences(&mut self, preferences: Preferences) -> Result<Library, String>;
    /// Opens a desktop in its own session window; returns the session identifier.
    fn launch(
        &mut self,
        profile: &Profile,
        password: &str,
        fullscreen: bool,
        audio: &crate::audio::Settings,
    ) -> Result<String, String>;
    fn poll(&mut self) -> Status;
    /// What decides when to [`poll`](Self::poll) again, if anything is running.
    fn watch(&self) -> Option<Watch> {
        None
    }
    fn disconnect(&mut self, session: &str);
    fn disconnect_all(&mut self);
    fn disconnecting(&self) -> bool {
        false
    }
    /// The password the user asked to remember for a computer, if any.
    fn saved_password(&mut self, credentials: &Credentials) -> CredentialFuture<Option<Zeroizing<String>>>;
    /// Whether a password is remembered for a computer, without reading it.
    fn has_saved_password(&mut self, credentials: &Credentials) -> CredentialFuture<bool>;
    fn save_password(&mut self, profile: &Profile, password: &str) -> CredentialFuture<()>;
    /// Forgets a computer's password; nothing to forget is not an error.
    fn forget_password(&mut self, credentials: &Credentials) -> CredentialFuture<()>;
}

/// `$XDG_CONFIG_HOME/io.winrdp.Next` and `$XDG_DATA_HOME/io.winrdp.Next/logs`: where the
/// Tauri launcher kept the library and session logs, so both carry over.
pub fn config_dir() -> PathBuf {
    xdg("XDG_CONFIG_HOME", ".config").join("io.winrdp.Next")
}
pub fn log_dir() -> PathBuf {
    xdg("XDG_DATA_HOME", ".local/share").join("io.winrdp.Next").join("logs")
}
fn xdg(var: &str, fallback: &str) -> PathBuf {
    match std::env::var_os(var).map(PathBuf::from) {
        Some(dir) if dir.is_absolute() => dir,
        _ => PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(fallback),
    }
}

/// The session log filter unless `IRONRDP_LOG` says otherwise: connection and transport
/// events. Add `ironrdp_perf=debug` to include per-second session measurements.
const DEFAULT_LOG_FILTER: &str = "info";
/// Session logs and status files older than this are deleted when the launcher starts.
const LOG_RETENTION: Duration = Duration::from_secs(14 * 24 * 60 * 60);

pub struct Real {
    store: Store,
    log_dir: PathBuf,
    children: HashMap<String, Child>,
    closing: HashMap<String, (Child, Instant)>,
}
impl Real {
    pub fn new() -> Self {
        let log_dir = log_dir();
        prune_logs(&log_dir, LOG_RETENTION);
        Self {
            store: Store {
                path: config_dir().join("computers.json"),
            },
            log_dir,
            children: HashMap::new(),
            closing: HashMap::new(),
        }
    }
    fn change(&mut self, edit: impl FnOnce(&mut Library) -> Result<(), String>) -> Result<Library, String> {
        let _lock = self.store.edit_lock()?;
        let mut library = self.store.load()?;
        edit(&mut library)?;
        self.store.save(&library)?;
        Ok(library)
    }
}
impl Backend for Real {
    fn load(&mut self) -> Result<Library, String> {
        self.store.load()
    }
    fn record_connection(&mut self, account: &Credentials) -> Result<Library, String> {
        let _lock = self.store.edit_lock()?;
        let mut library = self.store.load()?;
        if account.stamp(&mut library) {
            self.store.save(&library)?;
        }
        Ok(library)
    }
    fn save_profile(&mut self, profile: Profile) -> Result<(Library, String), String> {
        let mut id = String::new();
        let library = self.change(|library| {
            id = library.upsert(profile)?;
            Ok(())
        })?;
        Ok((library, id))
    }
    fn delete_profile(&mut self, id: &str) -> Result<Library, String> {
        self.change(|library| {
            library.remove(id);
            Ok(())
        })
    }
    fn save_preferences(&mut self, preferences: Preferences) -> Result<Library, String> {
        self.change(|library| {
            library.preferences = preferences;
            Ok(())
        })
    }
    fn launch(
        &mut self,
        profile: &Profile,
        password: &str,
        fullscreen: bool,
        audio: &crate::audio::Settings,
    ) -> Result<String, String> {
        if password.is_empty() || password.len() > 4096 || password.contains('\0') {
            return Err("Enter an account password, up to 4096 bytes.".into());
        }
        let bin = session_binary()?;
        let session = uuid::Uuid::new_v4().to_string();
        fs::create_dir_all(&self.log_dir).map_err(|e| e.to_string())?;
        let log = self.log_dir.join(format!("session-{session}.log"));
        let status = status_file(&self.log_dir, &session);
        let _ = fs::remove_file(&status);
        let mut command = session_command(&bin, profile, fullscreen, audio, &status, &log);
        let mut child = command
            .spawn()
            .map_err(|e| format!("Could not start the session window: {e}"))?;
        // The byte length preserves whitespace. Keep the write end private
        // to the launcher so EOF also signals an unexpected launcher exit.
        let sent = child.stdin.as_mut().is_some_and(|input| {
            let length = u16::try_from(password.len()).expect("bounded above");
            input
                .write_all(&length.to_be_bytes())
                .and_then(|()| input.write_all(password.as_bytes()))
                .is_ok()
        });
        if !sent {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Could not pass the account password to the session window.".into());
        }
        self.children.insert(session.clone(), child);
        Ok(session)
    }
    fn poll(&mut self) -> Status {
        let mut status = Status::default();
        let log_dir = self.log_dir.clone();
        let now = Instant::now();
        self.closing.retain(|id, (child, deadline)| {
            if matches!(child.try_wait(), Ok(None)) {
                if now >= *deadline {
                    // The window itself gives the peer two seconds. Only
                    // force a stuck process, and reap it on a later poll.
                    let _ = child.kill();
                }
                return true;
            }
            let _ = fs::remove_file(status_file(&log_dir, id));
            false
        });
        self.children.retain(|id, child| match child.try_wait() {
            Ok(Some(exit)) => {
                let report = read_status(&log_dir, id).and_then(|value| serde_json::from_value(value).ok());
                let _ = fs::remove_file(status_file(&log_dir, id));
                status.ended.push(Ended {
                    session: id.clone(),
                    code: exit.code(),
                    report,
                });
                false
            }
            _ => {
                // A record without a label is a failure notice, not a transport.
                let transport = read_status(&log_dir, id).and_then(|value| serde_json::from_value(value).ok());
                status.live.push(Live {
                    session: id.clone(),
                    transport,
                });
                true
            }
        });
        status
    }
    fn watch(&self) -> Option<Watch> {
        let open = self.children.values().map(|child| (child, None));
        let closing = self.closing.values().map(|(child, deadline)| (child, Some(*deadline)));
        let mut processes: Vec<_> = open
            .chain(closing)
            .map(|(child, deadline)| Process {
                id: child.id(),
                deadline,
            })
            .collect();
        // The maps have no order of their own, and the same processes must make the same watch.
        processes.sort_unstable();
        (!processes.is_empty()).then(|| Watch {
            status_dir: self.log_dir.clone(),
            processes,
        })
    }
    fn disconnect(&mut self, session: &str) {
        if let Some(mut child) = self.children.remove(session) {
            drop(child.stdin.take());
            self.closing
                .insert(session.into(), (child, Instant::now() + Duration::from_secs(3)));
        }
    }
    fn disconnect_all(&mut self) {
        let ids: Vec<String> = self.children.keys().cloned().collect();
        for id in ids {
            self.disconnect(&id);
        }
    }
    fn disconnecting(&self) -> bool {
        !self.closing.is_empty()
    }
    fn saved_password(&mut self, credentials: &Credentials) -> CredentialFuture<Option<Zeroizing<String>>> {
        Box::pin(crate::keyring::get(credentials.clone()))
    }
    fn has_saved_password(&mut self, credentials: &Credentials) -> CredentialFuture<bool> {
        Box::pin(crate::keyring::has(credentials.clone()))
    }
    fn save_password(&mut self, profile: &Profile, password: &str) -> CredentialFuture<()> {
        let label = format!(
            "Win RDP: {} ({} at {})",
            profile.name, profile.username, profile.address
        );
        Box::pin(crate::keyring::set(
            Credentials::from(profile),
            label,
            Zeroizing::new(password.to_owned()),
        ))
    }
    fn forget_password(&mut self, credentials: &Credentials) -> CredentialFuture<()> {
        Box::pin(crate::keyring::delete(credentials.clone()))
    }
}

/// The session process for one connection. Only its private stdin carries the password.
fn session_command(
    bin: &Path,
    profile: &Profile,
    fullscreen: bool,
    audio: &crate::audio::Settings,
    status: &Path,
    log: &Path,
) -> Command {
    let env_off = |var: &str| std::env::var(var).is_ok_and(|v| v == "0");
    let mut command = Command::new(bin);
    command
        .env("RDP_HOSTNAME", &profile.address)
        .env("RDP_USERNAME", &profile.username)
        .env_remove("RDP_PASSWORD")
        .arg("--password-stdin")
        .arg("--launcher-pipe")
        // Disable legacy graphical sign-in. The NLA handshake still uses TLS.
        .arg("--no-tls")
        .arg("--certificate-store")
        .arg(config_dir().join("certificates"))
        // Reliable RDP-UDP is on by default, offering MS-RDPEUDP version 2, which every
        // Windows host measured answers immediately; graphics (EGFX) are Soft-Synced onto
        // the tunnel and verified rendering. WINRDP_UDP=0 keeps a session on TCP. The
        // session falls back to TCP by itself when the UDP bootstrap fails.
        .env("IRONRDP_UDP", if env_off("WINRDP_UDP") { "0" } else { "1" })
        .env(
            "IRONRDP_UDP_OFFER",
            std::env::var("WINRDP_UDP_OFFER").unwrap_or_else(|_| "2".into()),
        )
        // The graphics pipeline (EGFX) is the fast path and is on by default;
        // WINRDP_EGFX=0 forces the legacy bitmap path.
        .env("IRONRDP_EGFX", if env_off("WINRDP_EGFX") { "0" } else { "1" })
        .env("WINRDP_TITLE", &profile.name)
        // The session publishes its transport (TCP / UDP v1-3) here; the tab shows it.
        .env("WINRDP_STATUS_FILE", status)
        .env("WINRDP_FULLSCREEN", if fullscreen { "1" } else { "0" })
        .env(
            "IRONRDP_LOG",
            std::env::var("IRONRDP_LOG").unwrap_or_else(|_| DEFAULT_LOG_FILTER.into()),
        )
        .env("WINRDP_ROTATE_LOG", "1")
        .arg("--log-file")
        .arg(log)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // Older versions filled in US even when no choice was made. Auto-detect
    // for those profiles and preserve any distinct per-computer preference.
    if profile.keyboard_layout != 0x0409 {
        command
            .arg("--keyboard-layout")
            .arg(format!("{:08X}", profile.keyboard_layout));
    }
    if let Some((width, height)) = parse_resolution(&profile.resolution) {
        // The session opens at this size and keeps it, scaling the picture to the window.
        command
            .args([
                "--desktop-width",
                &width.to_string(),
                "--desktop-height",
                &height.to_string(),
            ])
            .env("WINRDP_KEEP_RESOLUTION", "1");
    } else {
        command.env_remove("WINRDP_KEEP_RESOLUTION");
    }
    if !profile.clipboard {
        command.args(["--clipboard-type", "disable"]);
    }
    if profile.audio {
        command
            .arg("--audio-latency-ms")
            .arg(audio.buffer.milliseconds().to_string());
        if let Some(device) = &audio.output {
            command.arg("--audio-output-device").arg(device);
        }
    } else {
        command.arg("--audio-disable");
    }
    if profile.multiple_audio_devices && (profile.audio || profile.microphone) {
        command.arg("--multiple-audio-devices");
    }
    if profile.microphone {
        command.arg("--microphone");
        if let Some(device) = &audio.input {
            command.arg("--audio-input-device").arg(device);
        }
    }
    if profile.printer {
        command.env("WINRDP_PRINTER", "default");
    } else {
        // The profile owns redirection: a launcher environment override must not
        // re-enable a printer the user explicitly left disabled for this computer.
        command.env_remove("WINRDP_PRINTER");
    }
    command
}
fn session_binary() -> Result<PathBuf, String> {
    if let Some(p) = std::env::var_os("WINRDP_SESSION_BIN") {
        let p = PathBuf::from(p);
        if p.is_file() {
            return Ok(p);
        }
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let dir = exe.parent().ok_or("No executable directory")?;
    let candidate = dir.join("winrdp-session");
    if candidate.is_file() {
        return Ok(candidate);
    }
    Err("The winrdp-session program was not found next to winrdp-next. Set WINRDP_SESSION_BIN.".into())
}
/// Deletes `session-*` logs and status files not written to for `max_age`. By age only:
/// another launcher may be running, and its sessions' files must survive.
fn prune_logs(dir: &Path, max_age: Duration) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let old = entry
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age > max_age);
        if old
            && entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with("session-"))
        {
            let _ = fs::remove_file(entry.path());
        }
    }
}
fn status_file(log_dir: &Path, session: &str) -> PathBuf {
    log_dir.join(format!("session-{session}{STATUS_SUFFIX}"))
}
fn read_status(log_dir: &Path, session: &str) -> Option<serde_json::Value> {
    fs::read(status_file(log_dir, session))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
}

/// An in-memory backend: fictional computers, sessions that only exist as records.
/// Tests drive it by queueing what the next [`Backend::poll`] reports.
#[derive(Default)]
#[cfg_attr(not(test), allow(dead_code))]
pub struct Demo {
    pub library: Library,
    pub launches: Vec<(String, String, bool)>,
    pub killed: Vec<String>,
    pub pending: Status,
    pub live: HashMap<String, Option<Transport>>,
    /// Remembered passwords by computer identifier, standing in for the keyring.
    pub passwords: HashMap<Credentials, String>,
    next: u32,
}
#[cfg_attr(not(test), allow(dead_code))]
impl Demo {
    pub fn with(library: Library) -> Self {
        Self {
            library,
            ..Self::default()
        }
    }
    /// Sample computers with documentation addresses, as the website screenshots show.
    pub fn sample() -> Self {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        let computer = |id: u128, name: &str, address: &str, user: &str, ago_hours: Option<i64>| Profile {
            id: uuid::Uuid::from_u128(id).to_string(),
            name: name.into(),
            address: address.into(),
            username: user.into(),
            last_connected: ago_hours
                .map(|h| crate::library::format_iso(now - h * 3_600_000))
                .unwrap_or_default(),
            ..Profile::draft()
        };
        let mut office = computer(1, "Office PC", "192.0.2.10", "alex", Some(1));
        office.favorite = true;
        office.printer = true;
        office.group = "Work".into();
        let mut studio = computer(3, "Studio", "192.0.2.30", "alex", Some(72));
        studio.fullscreen = true;
        studio.microphone = true;
        Self::with(Library {
            computers: vec![
                office,
                computer(2, "Lab", "192.0.2.20", "admin", Some(24)),
                studio,
                computer(4, "Home PC", "192.0.2.40", "alex", None),
            ],
            ..Library::default()
        })
    }
}
impl Backend for Demo {
    fn load(&mut self) -> Result<Library, String> {
        Ok(self.library.clone())
    }
    fn record_connection(&mut self, account: &Credentials) -> Result<Library, String> {
        account.stamp(&mut self.library);
        Ok(self.library.clone())
    }
    fn save_profile(&mut self, profile: Profile) -> Result<(Library, String), String> {
        let id = self.library.upsert(profile)?;
        Ok((self.library.clone(), id))
    }
    fn delete_profile(&mut self, id: &str) -> Result<Library, String> {
        self.library.remove(id);
        Ok(self.library.clone())
    }
    fn save_preferences(&mut self, preferences: Preferences) -> Result<Library, String> {
        self.library.preferences = preferences;
        Ok(self.library.clone())
    }
    fn launch(
        &mut self,
        profile: &Profile,
        password: &str,
        fullscreen: bool,
        _audio: &crate::audio::Settings,
    ) -> Result<String, String> {
        if password.is_empty() {
            return Err("Enter an account password, up to 4096 bytes.".into());
        }
        self.next += 1;
        let session = format!("demo-session-{}", self.next);
        self.launches.push((profile.id.clone(), session.clone(), fullscreen));
        self.live.insert(session.clone(), None);
        Ok(session)
    }
    fn poll(&mut self) -> Status {
        let mut status = std::mem::take(&mut self.pending);
        for ended in &status.ended {
            self.live.remove(&ended.session);
        }
        for live in &status.live {
            self.live.insert(live.session.clone(), live.transport.clone());
        }
        status.live = self
            .live
            .iter()
            .map(|(session, transport)| Live {
                session: session.clone(),
                transport: transport.clone(),
            })
            .collect();
        status
    }
    fn disconnect(&mut self, session: &str) {
        self.live.remove(session);
        self.killed.push(session.into());
    }
    fn disconnect_all(&mut self) {
        self.killed.extend(self.live.drain().map(|(session, _)| session));
    }
    fn saved_password(&mut self, credentials: &Credentials) -> CredentialFuture<Option<Zeroizing<String>>> {
        let password = self.passwords.get(credentials).map(|p| Zeroizing::new(p.clone()));
        Box::pin(std::future::ready(Ok(password)))
    }
    fn has_saved_password(&mut self, credentials: &Credentials) -> CredentialFuture<bool> {
        Box::pin(std::future::ready(Ok(self.passwords.contains_key(credentials))))
    }
    fn save_password(&mut self, profile: &Profile, password: &str) -> CredentialFuture<()> {
        self.passwords.insert(Credentials::from(profile), password.to_owned());
        Box::pin(std::future::ready(Ok(())))
    }
    fn forget_password(&mut self, credentials: &Credentials) -> CredentialFuture<()> {
        self.passwords.remove(credentials);
        Box::pin(std::future::ready(Ok(())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command_for(profile: &Profile) -> Command {
        command_with_audio(profile, &crate::audio::Settings::default())
    }

    fn command_with_audio(profile: &Profile, audio: &crate::audio::Settings) -> Command {
        session_command(
            Path::new("winrdp-session"),
            profile,
            false,
            audio,
            Path::new("session.status.json"),
            Path::new("session.log"),
        )
    }

    #[test]
    fn launcher_requires_nla_and_passes_no_password_in_the_environment() {
        let command = command_for(&Profile::draft());
        let args = command.get_args().collect::<Vec<_>>();
        assert!(args.iter().any(|arg| *arg == "--password-stdin"));
        assert!(args.iter().any(|arg| *arg == "--launcher-pipe"));
        assert!(args.iter().any(|arg| *arg == "--no-tls"));
        assert!(args.iter().any(|arg| *arg == "--certificate-store"));
        assert!(!args.iter().any(|arg| *arg == "--no-credssp" || *arg == "--password"));
        assert!(
            command
                .get_envs()
                .any(|(key, value)| key == "RDP_PASSWORD" && value.is_none())
        );
    }

    #[test]
    fn legacy_defaults_allow_auto_detection_and_distinct_keyboard_choices_are_kept() {
        let mut profile = Profile::draft();
        assert!(!command_for(&profile).get_args().any(|arg| arg == "--keyboard-layout"));
        profile.keyboard_layout = 0x041a;
        let command = command_for(&profile);
        let args = command.get_args().collect::<Vec<_>>();
        assert!(
            args.windows(2)
                .any(|pair| pair[0] == "--keyboard-layout" && pair[1] == "0000041A")
        );
    }

    #[test]
    fn multiple_devices_require_opt_in_and_an_enabled_audio_direction() {
        let mut profile = Profile::draft();
        let has = |profile: &Profile, flag: &str| command_for(profile).get_args().any(|argument| argument == flag);
        assert!(!has(&profile, "--multiple-audio-devices"));
        profile.multiple_audio_devices = true;
        assert!(has(&profile, "--multiple-audio-devices"));
        assert!(!has(&profile, "--microphone"));
        profile.audio = false;
        assert!(!has(&profile, "--multiple-audio-devices"));
        profile.microphone = true;
        assert!(has(&profile, "--multiple-audio-devices"));
        assert!(has(&profile, "--microphone"));
        assert!(has(&profile, "--audio-disable"));
    }

    #[test]
    fn audio_device_choices_only_apply_to_enabled_directions() {
        let audio = crate::audio::Settings {
            input: Some("alsa:microphone".into()),
            output: Some("alsa:headphones".into()),
            buffer: crate::audio::Buffer::Long,
        };
        let mut profile = Profile::draft();
        let command = command_with_audio(&profile, &audio);
        let args = command.get_args().collect::<Vec<_>>();
        assert!(
            args.windows(2)
                .any(|pair| pair == ["--audio-output-device", "alsa:headphones"])
        );
        assert!(args.windows(2).any(|pair| pair == ["--audio-latency-ms", "200"]));
        assert!(
            !args
                .iter()
                .any(|arg| *arg == "--microphone" || *arg == "--audio-input-device")
        );

        profile.audio = false;
        profile.microphone = true;
        let command = command_with_audio(&profile, &audio);
        let args = command.get_args().collect::<Vec<_>>();
        assert!(
            args.windows(2)
                .any(|pair| pair == ["--audio-input-device", "alsa:microphone"])
        );
        assert!(args.iter().any(|arg| *arg == "--microphone"));
        assert!(
            !args
                .iter()
                .any(|arg| *arg == "--audio-output-device" || *arg == "--audio-latency-ms")
        );
    }

    #[test]
    fn a_disabled_printer_cannot_be_enabled_by_the_launcher_environment() {
        let command = command_for(&Profile::draft());
        let printer = command
            .get_envs()
            .find(|(key, _)| *key == "WINRDP_PRINTER")
            .map(|(_, value)| value);
        assert_eq!(
            printer,
            Some(None),
            "the child must explicitly remove the inherited variable"
        );
    }

    #[test]
    fn enabled_printer_and_microphone_options_reach_the_session() {
        let mut profile = Profile::draft();
        profile.printer = true;
        profile.microphone = true;
        let command = command_for(&profile);
        assert!(
            command
                .get_envs()
                .any(|(key, value)| { key == "WINRDP_PRINTER" && value == Some(std::ffi::OsStr::new("default")) })
        );
        assert!(command.get_args().any(|argument| argument == "--microphone"));
    }

    #[test]
    fn disabled_clipboard_and_audio_options_reach_the_session() {
        let mut profile = Profile::draft();
        profile.clipboard = false;
        profile.audio = false;
        let command = command_for(&profile);
        let arguments: Vec<_> = command.get_args().collect();
        assert!(arguments.windows(2).any(|pair| pair == ["--clipboard-type", "disable"]));
        assert!(arguments.iter().any(|argument| *argument == "--audio-disable"));
        assert!(!arguments.iter().any(|argument| *argument == "--microphone"));
    }

    #[test]
    fn a_fixed_resolution_reaches_the_session_and_matching_the_window_does_not() {
        let mut profile = Profile::draft();
        let command = command_for(&profile);
        assert!(!command.get_args().any(|argument| argument == "--desktop-width"));
        assert!(
            command
                .get_envs()
                .any(|(key, value)| key == "WINRDP_KEEP_RESOLUTION" && value.is_none())
        );

        profile.resolution = "1920x1080".into();
        let command = command_for(&profile);
        let arguments: Vec<_> = command.get_args().collect();
        assert!(arguments.windows(2).any(|pair| pair == ["--desktop-width", "1920"]));
        assert!(arguments.windows(2).any(|pair| pair == ["--desktop-height", "1080"]));
        assert!(
            command
                .get_envs()
                .any(|(key, value)| { key == "WINRDP_KEEP_RESOLUTION" && value == Some(std::ffi::OsStr::new("1")) })
        );
    }

    #[test]
    fn pruning_deletes_only_old_session_files() {
        let dir = std::env::temp_dir().join(format!("winrdp-prune-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        for name in [
            "session-old.log",
            "session-old.status.json",
            "session-new.log",
            "notes.txt",
        ] {
            fs::write(dir.join(name), b"x").unwrap();
        }
        let a_month_ago = std::time::SystemTime::now() - Duration::from_secs(30 * 24 * 60 * 60);
        for name in ["session-old.log", "session-old.status.json", "notes.txt"] {
            fs::File::options()
                .write(true)
                .open(dir.join(name))
                .unwrap()
                .set_modified(a_month_ago)
                .unwrap();
        }
        prune_logs(&dir, LOG_RETENTION);
        let mut left: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(left, ["notes.txt", "session-new.log"]);
        fs::remove_dir_all(dir).unwrap();
    }
}

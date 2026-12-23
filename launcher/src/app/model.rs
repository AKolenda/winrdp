// SPDX-License-Identifier: AGPL-3.0-only
//! UI state and typed messages shared by the launcher update loop and its views.
use iced::{keyboard, window};
use zeroize::Zeroizing;

use crate::backend::{Credentials, Transport};
use crate::host;
use crate::library::{Profile, format_resolution, parse_resolution};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Quick,
    Computers,
    Favourites,
    Open,
}
/// The longer explanations in Settings, each folded under one line until asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Details {
    Protocol,
    Sharing,
}

/// The per-connection options shared by the simple window's options and the computer dialog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConnectionOptions {
    pub fullscreen: bool,
    pub clipboard: bool,
    pub audio: bool,
    pub microphone: bool,
    pub multiple_audio_devices: bool,
    pub printer: bool,
    /// A fixed desktop size; `None` follows the window.
    pub resolution: Option<(u16, u16)>,
}
impl Default for ConnectionOptions {
    /// The defaults for a computer that is not saved yet: clipboard and audio on.
    fn default() -> Self {
        Self {
            fullscreen: false,
            clipboard: true,
            audio: true,
            microphone: false,
            multiple_audio_devices: false,
            printer: false,
            resolution: None,
        }
    }
}
impl ConnectionOptions {
    pub fn from_profile(p: &Profile) -> Self {
        Self {
            fullscreen: p.fullscreen,
            clipboard: p.clipboard,
            audio: p.audio,
            microphone: p.microphone,
            multiple_audio_devices: p.multiple_audio_devices && (p.audio || p.microphone),
            printer: p.printer,
            resolution: parse_resolution(&p.resolution),
        }
    }
    pub(super) fn apply_to_profile(self, p: &mut Profile) {
        p.fullscreen = self.fullscreen;
        p.clipboard = self.clipboard;
        p.audio = self.audio;
        p.microphone = self.microphone;
        p.multiple_audio_devices = self.multiple_audio_devices && (self.audio || self.microphone);
        p.printer = self.printer;
        p.resolution = format_resolution(self.resolution);
    }

    pub(super) fn set(&mut self, option: ConnectionOption, enabled: bool) {
        match option {
            ConnectionOption::Fullscreen => self.fullscreen = enabled,
            ConnectionOption::Clipboard => self.clipboard = enabled,
            ConnectionOption::Audio | ConnectionOption::Microphone => {
                let direction = match option {
                    ConnectionOption::Audio => &mut self.audio,
                    _ => &mut self.microphone,
                };
                // Choosing all speakers must never carry over to newly enabled microphones.
                if enabled && !*direction {
                    self.multiple_audio_devices = false;
                }
                *direction = enabled;
                if !self.audio && !self.microphone {
                    self.multiple_audio_devices = false;
                }
            }
            ConnectionOption::MultipleAudioDevices => {
                self.multiple_audio_devices = enabled && (self.audio || self.microphone);
            }
            ConnectionOption::Printer => self.printer = enabled,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectionOption {
    Fullscreen,
    Clipboard,
    Audio,
    Microphone,
    MultipleAudioDevices,
    Printer,
}

#[derive(Clone, Debug, PartialEq)]
pub enum SessionState {
    Connecting,
    Connected,
}
/// A desktop open in its own session window.
#[derive(Debug)]
pub struct Session {
    pub id: String,
    pub name: String,
    pub profile_id: String,
    pub state: SessionState,
    pub transport: Option<Transport>,
    pub(super) stamped: bool,
    pub(super) credentials: Credentials,
    pub(super) remembered: bool,
    /// Held only for an explicit request to save after successful sign-in.
    pub(super) to_remember: Option<Secret>,
}
impl Session {
    pub fn address(&self) -> &str {
        &self.credentials.address
    }

    pub fn label(&self) -> &str {
        self.transport.as_ref().map_or("", |t| t.label.as_str())
    }
}

#[derive(Debug)]
pub struct ComputerForm {
    pub editing: Option<String>,
    pub connect_after: bool,
    pub title: &'static str,
    pub name: String,
    pub address: String,
    pub username: String,
    pub options: ConnectionOptions,
    pub favourite: bool,
    /// A password is remembered in the keyring for the computer being edited.
    pub saved_password: bool,
    /// Identifies this dialog's latest keyring request; late replies cannot change a reopened form.
    pub(super) keyring_request: u64,
    pub error: Option<String>,
}
impl ComputerForm {
    /// Compare the draft as Save would persist it before offering a destructive keyring action.
    pub(super) fn matches_credentials(&self, credentials: &Credentials) -> bool {
        self.editing.as_deref() == Some(credentials.profile_id.as_str())
            && self.address.trim() == credentials.address
            && self.username.trim() == credentials.username
    }
}
/// A password on its way through the UI: zeroed on drop, and never printed by `Debug`.
#[derive(Clone, Default)]
pub struct Secret(Zeroizing<String>);
impl Secret {
    pub fn as_str(&self) -> &str {
        &self.0
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}
impl From<String> for Secret {
    fn from(value: String) -> Self {
        Self(Zeroizing::new(value))
    }
}
impl From<Zeroizing<String>> for Secret {
    fn from(value: Zeroizing<String>) -> Self {
        Self(value)
    }
}
impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(..)")
    }
}

#[derive(Debug)]
pub struct PasswordForm {
    pub profile: String,
    pub(super) credentials: Credentials,
    /// Cancelling or typing discards a pending automatic sign-in.
    pub lookup: Option<u64>,
    pub title: String,
    pub account: String,
    pub error: Option<String>,
    pub password: Secret,
    pub fullscreen: bool,
    /// Keep the password in the keyring once the desktop connects.
    pub remember: bool,
}
#[derive(Clone, Debug, PartialEq)]
pub enum Confirmed {
    Disconnect(String),
    Remove(String),
    Quit,
    Install,
}
#[derive(Debug)]
pub struct Confirm {
    pub title: String,
    pub text: String,
    pub yes: &'static str,
    pub action: Confirmed,
}
#[derive(Debug)]
pub enum Dialog {
    Computer(ComputerForm),
    Password(PasswordForm),
    Confirm(Confirm),
    Sharing,
    Settings,
}

#[derive(Debug, Default)]
pub struct HostPanel {
    pub status: Option<host::Status>,
    pub mode: Option<host::Mode>,
    pub user: String,
    pub pass: Secret,
    pub busy: bool,
    pub revealed: Option<(host::Target, host::SignIn)>,
    pub shortcut_microphone: bool,
    pub(super) selected_address: Option<std::net::Ipv4Addr>,
    pub(super) reveal_id: u64,
    pub(super) unfocused: bool,
}
impl HostPanel {
    pub fn hide_sign_in(&mut self) {
        self.revealed = None;
        self.reveal_id = self.reveal_id.wrapping_add(1);
    }

    /// A blank password asks GNOME to store a fresh generated sign-in.
    pub fn needs_credentials(&self) -> bool {
        self.status.as_ref().is_some_and(|s| s.can_enable() && !s.credentials)
    }
}

pub struct Toast {
    pub text: String,
    pub(super) seq: u64,
}

#[derive(Clone, Debug)]
pub enum Message {
    WindowOpened(Option<window::Id>),
    Tick,
    Drag,
    DragResize(window::Direction),
    Minimize,
    CloseRequested,
    Key(keyboard::Key, keyboard::Modifiers),
    CommandHeld(bool),
    // Quick connect
    BoxInput(String),
    BoxPaste(String),
    ResetOptions,
    OptionsToggle,
    SetConnectionOption(ConnectionOption, bool),
    SetResolution(Option<(u16, u16)>),
    Choose(String),
    Activate(String),
    ConnectChosen,
    NewFromBox,
    EditChosen,
    // Saved computer picker
    ShowPage(Page),
    FilterInput(String),
    FilterPaste(String),
    FilterSubmit,
    NewComputer,
    RowPressed(String),
    SelectComputer,
    ToggleFavourite(String),
    Disconnect(String),
    Edit(String),
    // dialogs
    FormName(String),
    FormAddress(String),
    FormUsername(String),
    FormConnectionOption(ConnectionOption, bool),
    FormResolution(Option<(u16, u16)>),
    FormFavourite(bool),
    FormForgetPassword,
    FormSave,
    FormRemove,
    PasswordInput(Secret),
    PasswordFullscreen(bool),
    PasswordRemember(bool),
    PasswordSubmit,
    PasswordLoaded {
        request: u64,
        credentials: Credentials,
        result: Result<Option<Secret>, String>,
    },
    PasswordPresence {
        request: u64,
        credentials: Credentials,
        result: Result<bool, String>,
    },
    PasswordStored {
        credentials: Credentials,
        result: Result<(), String>,
    },
    PasswordForgotten {
        request: Option<u64>,
        credentials: Credentials,
        result: Result<(), String>,
    },
    ConfirmYes,
    CloseDialog,
    OpenSharing,
    OpenSettings,
    CheckUpdates,
    UpdatesChecked(Result<semver::Version, String>),
    AutomaticUpdates(bool),
    DismissUpdate,
    InstallUpdate,
    UpdateInstalled(Result<(), String>),
    Restart,
    ToggleDetails(Details),
    SetDark(bool),
    RefreshAudio,
    AudioDevices(crate::audio::Devices),
    AudioOutput(Option<String>),
    AudioInput(Option<String>),
    AudioBuffer(crate::audio::Buffer),
    // hosting
    HostRefresh,
    HostLoaded(host::Status),
    HostEnabled(Result<host::Status, String>),
    HostDisabled(Result<host::Status, String>),
    HostSwitch(bool),
    HostMode(host::Mode),
    HostControl(bool),
    HostConfigured(Result<host::Status, String>),
    HostUser(String),
    HostPass(Secret),
    HostSubmit,
    LoginSwitch(bool),
    LoginChanged(bool, Result<host::Status, String>),
    HostReveal(host::Target),
    HostRevealed(u64, host::Target, Result<host::SignIn, String>),
    HostHide(u64),
    HostFocus(bool),
    HostAddress(std::net::Ipv4Addr),
    HostCopyAddress(host::Target),
    HostShortcutMicrophone(bool),
    HostSaveShortcut(host::Target),
    HostOpenSettings,
    Notify(String),
    DismissToast,
    ToastExpired(u64),
}

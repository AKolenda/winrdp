// SPDX-License-Identifier: AGPL-3.0-only
//! Coordinates window messages, settings and application state.
//! Computer editing and selection live in `computers`; session lifecycle lives in
//! `connections`. The shared UI types are in `model`, and drawing is in `crate::view`.
mod computers;
mod connections;
#[cfg(test)]
mod host_tests;
mod hosting;
mod model;
mod updates;
pub use updates::State as UpdateState;

pub use model::{
    ComputerForm, Confirm, ConnectionOption, ConnectionOptions, Details, Dialog, Message, Page, PasswordForm, Session,
    SessionState,
};
use model::{Confirmed, HostPanel, Secret, Toast};

use std::collections::HashSet;
use std::time::Duration;

use iced::keyboard::{self, Key, key::Named};
use iced::widget::{Id, operation};
use iced::{Size, Subscription, Task, event, window};

use crate::backend::{Backend, Credentials};
use crate::host;
use crate::library::{Library, Preferences, Profile, parse_iso};
use crate::style::{self, Tokens};

pub const COMPUTER_BOX: &str = "computer-box";
pub const FILTER: &str = "filter";
pub const PASSWORD: &str = "password";
pub const FORM_NAME: &str = "form-name";
pub const FORM_USERNAME: &str = "form-username";
pub const HOST_USER: &str = "host-user";
/// The visible computer list.
pub const MAIN_SCROLL: &str = "main-scroll";

enum Shortcut {
    Escape,
    Tab,
    NewComputer,
    Settings,
}

fn shortcut(key: &Key, modifiers: keyboard::Modifiers) -> Option<Shortcut> {
    match key.as_ref() {
        Key::Named(Named::Escape) => Some(Shortcut::Escape),
        Key::Named(Named::Tab) => Some(Shortcut::Tab),
        Key::Character("n") if modifiers.command() => Some(Shortcut::NewComputer),
        Key::Character(",") if modifiers.command() => Some(Shortcut::Settings),
        _ => None,
    }
}

pub struct App {
    backend: Box<dyn Backend>,
    pub library: Library,
    pub version: &'static str,
    pub user: String,
    pub page: Page,
    /// The Settings explanations unfolded right now.
    pub details: Vec<Details>,
    pub audio_devices: crate::audio::Devices,
    pub audio_busy: bool,
    // Quick connect
    pub computer_box: String,
    pub chosen: Option<String>,
    /// Keep the same matches under the pointer when the first click fills in an address.
    pub quick_query: String,
    pub options_open: bool,
    pub options: ConnectionOptions,
    /// The options set while the box names no saved computer, kept for the new one it will become.
    draft_options: ConnectionOptions,
    // Browse holds a provisional selection until Select is pressed.
    pub pending: Option<String>,
    pub filter: String,
    pub sessions: Vec<Session>,
    /// Do not automatically resubmit a refused keyring entry in this launcher.
    refused_passwords: HashSet<Credentials>,
    /// Open dialogs, topmost last.
    pub dialogs: Vec<Dialog>,
    pub toast: Option<Toast>,
    toast_seq: u64,
    credential_seq: u64,
    pub host: HostPanel,
    pub updates: updates::Updates,
    command_held: bool,
    quitting: bool,
    pub window: Option<window::Id>,
}

/// Looks like a computer address rather than part of a saved name: `name.domain`, `a.b.c.d`, `host:port`.
pub fn looks_like_address(v: &str) -> bool {
    let (host, port) = v.rsplit_once(':').map_or((v, None), |(h, p)| (h, Some(p)));
    let host_ok = !host.is_empty()
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
        && !host.split('.').any(str::is_empty);
    let port_ok = port.is_none_or(|p| !p.is_empty() && p.bytes().all(|c| c.is_ascii_digit()));
    host_ok && port_ok && (v.contains('.') || v.contains(':'))
}
/// Newest "last opened" first, then by name.
pub fn by_recent(a: &Profile, b: &Profile) -> std::cmp::Ordering {
    b.last_connected
        .cmp(&a.last_connected)
        .then_with(|| a.name.cmp(&b.name))
}
pub fn relative_date(iso: &str, now_ms: i64) -> String {
    let Some(timestamp) = parse_iso(iso) else {
        return "before".into();
    };
    let elapsed_days = now_ms.saturating_sub(timestamp).div_euclid(86_400_000);
    match elapsed_days {
        ..=0 => "today".into(),
        1 => "yesterday".into(),
        2..=29 => format!("{elapsed_days} days ago"),
        _ => iso.get(..10).unwrap_or(iso).into(),
    }
}

impl App {
    pub fn new(mut backend: Box<dyn Backend>) -> (Self, Option<String>) {
        let (library, error) = match backend.load() {
            Ok(l) => (l, None),
            Err(e) => (Library::default(), Some(e)),
        };
        let mut app = Self {
            backend,
            library,
            version: env!("CARGO_PKG_VERSION"),
            user: std::env::var("USER").unwrap_or_default(),
            page: Page::Quick,
            details: Vec::new(),
            audio_devices: crate::audio::Devices::default(),
            audio_busy: false,
            computer_box: String::new(),
            chosen: None,
            quick_query: String::new(),
            pending: None,
            options_open: false,
            options: ConnectionOptions::default(),
            draft_options: ConnectionOptions::default(),
            filter: String::new(),
            sessions: Vec::new(),
            refused_passwords: HashSet::new(),
            dialogs: Vec::new(),
            toast: None,
            toast_seq: 0,
            credential_seq: 0,
            host: HostPanel::default(),
            updates: updates::Updates::default(),
            command_held: false,
            quitting: false,
            window: None,
        };
        app.resync();
        (app, error)
    }
    pub fn tokens(&self) -> Tokens {
        if self.library.preferences.dark {
            style::DARK
        } else {
            style::LIGHT
        }
    }
    pub fn title(&self) -> String {
        "Win RDP".into()
    }
    fn credential_request(&mut self) -> u64 {
        self.credential_seq += 1;
        self.credential_seq
    }
    fn current_credentials(&self, credentials: &Credentials) -> bool {
        self.profile(&credentials.profile_id)
            .is_some_and(|profile| Credentials::from(profile) == *credentials)
    }
    /// Shows a self-dismissing notice; longer when it carries detail lines.
    fn notify(&mut self, text: impl Into<String>) -> Task<Message> {
        let text = text.into();
        let wait = if text.contains('\n') { 12 } else { 6 };
        self.toast_seq += 1;
        let seq = self.toast_seq;
        self.toast = Some(Toast { text, seq });
        Task::perform(tokio::time::sleep(Duration::from_secs(wait)), move |()| {
            Message::ToastExpired(seq)
        })
    }
    fn confirm_close(&mut self) -> Task<Message> {
        if self.quitting
            || self.dialogs.iter().any(|d| {
                matches!(
                    d,
                    Dialog::Confirm(Confirm {
                        action: Confirmed::Quit,
                        ..
                    })
                )
            })
        {
            return Task::none();
        }
        match self.sessions.len() {
            0 => self.quit(),
            open => {
                let lead = if open == 1 {
                    "One desktop is".to_owned()
                } else {
                    format!("{open} desktops are")
                };
                self.dialogs.push(Dialog::Confirm(Confirm {
                    title: "Close Win RDP?".into(),
                    text: format!(
                        "{lead} still open. The remote sessions stay signed in; every connection from this app closes."
                    ),
                    yes: "Close and disconnect",
                    action: Confirmed::Quit,
                }));
                Task::none()
            }
        }
    }
    fn quit(&mut self) -> Task<Message> {
        self.quitting = true;
        self.backend.disconnect_all();
        if self.backend.disconnecting() {
            Task::none()
        } else {
            iced::exit()
        }
    }

    // ---------- settings ----------
    fn save_preferences(&mut self, edit: impl FnOnce(&mut Preferences)) -> Result<(), String> {
        let mut preferences = self.library.preferences.clone();
        edit(&mut preferences);
        self.library = self.backend.save_preferences(preferences)?;
        self.resync();
        Ok(())
    }
    fn show_page(&mut self, page: Page) -> Task<Message> {
        if self.page == Page::Quick {
            self.filter.clear();
            self.pending = self.chosen.clone();
        } else if page != self.page {
            self.pending = None;
        }
        self.page = page;
        let field = if page == Page::Quick { COMPUTER_BOX } else { FILTER };
        Task::batch([
            operation::snap_to(MAIN_SCROLL, operation::RelativeOffset::START),
            operation::focus(Id::new(field)),
        ])
    }
    fn refresh_audio(&mut self) -> Task<Message> {
        if self.audio_busy {
            return Task::none();
        }
        self.audio_busy = true;
        Task::perform(
            async {
                tokio::task::spawn_blocking(crate::audio::Devices::discover)
                    .await
                    .unwrap_or_default()
            },
            Message::AudioDevices,
        )
    }

    fn save_audio(&mut self, edit: impl FnOnce(&mut crate::audio::Settings)) -> Task<Message> {
        match self.save_preferences(|preferences| edit(&mut preferences.audio)) {
            Ok(()) => Task::none(),
            Err(error) => self.notify(error),
        }
    }

    fn refresh_host(&mut self) -> Task<Message> {
        if self.host.busy {
            return Task::none();
        }
        self.host.hide_sign_in();
        self.host.busy = true;
        Task::perform(
            async { tokio::task::spawn_blocking(host::status).await.unwrap_or_default() },
            Message::HostLoaded,
        )
    }
    /// Turns sharing on, then reads the status back, so what the user is told is what happened.
    fn enable_host(&mut self, username: String) -> Task<Message> {
        if self.host.busy {
            return Task::none();
        }
        let password = std::mem::take(&mut self.host.pass);
        let mode = self.host.mode.unwrap_or_default();
        self.host.hide_sign_in();
        self.host.busy = true;
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || {
                    host::enable(&username, password.as_str(), mode).map(|()| host::status())
                })
                .await
                .unwrap_or_else(|e| Err(e.to_string()))
            },
            Message::HostEnabled,
        )
    }
    fn host_loaded(&mut self, mut status: host::Status) {
        self.host.busy = false;
        self.host.shortcut_microphone = false;
        self.host.selected_address = self.host.selected_address.filter(|ip| status.addresses.contains(ip));
        status.address = self.host.selected_address.or(status.address);
        if status.mirror_only && !status.sharing {
            self.host.mode = Some(host::Mode::Mirror);
        } else if self.host.mode.is_none() || status.sharing {
            self.host.mode = Some(if status.extend {
                host::Mode::Extend
            } else {
                host::Mode::Mirror
            });
        }
        if self.host.user.is_empty() {
            self.host.user = if self.user.trim().chars().count() >= 2 {
                self.user.clone()
            } else {
                "desktop".into()
            };
        }
        if status.credentials || status.sharing || status.sign_in_error.is_some() {
            self.host.pass = Secret::default();
        }
        self.host.status = Some(status);
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        if self.quitting {
            if matches!(message, Message::Tick) {
                let _ = self.backend.poll();
                if !self.backend.disconnecting() {
                    return iced::exit();
                }
            }
            return Task::none();
        }
        match message {
            Message::UpdateInstalled(result) => {
                self.updates.state = match result {
                    Ok(()) => UpdateState::Installed,
                    Err(error) => UpdateState::Failed(error),
                };
                Task::none()
            }
            // The install panel has no controls. Keep processing background
            // completions, especially the sharing refresh started by Settings.
            Message::Key(..)
            | Message::CloseRequested
            | Message::CloseDialog
            | Message::ConfirmYes
            | Message::Activate(_)
            | Message::ConnectChosen
            | Message::FormSave
            | Message::PasswordSubmit
                if matches!(self.updates.state, UpdateState::Installing) =>
            {
                Task::none()
            }
            Message::CheckUpdates => self.check_updates(),
            Message::UpdatesChecked(result) => {
                self.updates_checked(result);
                Task::none()
            }
            Message::AutomaticUpdates(on) => self.change_update_preferences(|u| u.manual_only = !on),
            Message::DismissUpdate => self.dismiss_update(),
            Message::InstallUpdate => self.install_update(false),
            Message::Restart => self.restart(),
            Message::WindowOpened(id) => {
                self.window = id;
                Task::none()
            }
            Message::Tick => self.poll(),
            Message::Drag => self.window.map_or_else(Task::none, window::drag),
            Message::DragResize(direction) => self
                .window
                .map_or_else(Task::none, |id| window::drag_resize(id, direction)),
            Message::Minimize => self.window.map_or_else(Task::none, |id| window::minimize(id, true)),
            Message::CloseRequested => self.confirm_close(),
            Message::Key(key, modifiers) => self.key(key, modifiers),
            Message::CommandHeld(held) => {
                self.command_held = held;
                Task::none()
            }
            // X11 also delivers Ctrl+, as text to the focused field when opening Settings.
            // Pasting has a separate event and cutting cannot add a comma.
            Message::BoxInput(value) if self.settings_shortcut(&self.computer_box, &value) => Task::none(),
            Message::FilterInput(value) if self.settings_shortcut(&self.filter, &value) => Task::none(),
            Message::BoxInput(value) | Message::BoxPaste(value) => {
                self.computer_box = value;
                self.quick_query = self.computer_box.trim().to_lowercase();
                self.sync_simple();
                operation::snap_to(MAIN_SCROLL, operation::RelativeOffset::START)
            }
            Message::Choose(id) => {
                if self.page == Page::Quick {
                    self.choose(&id);
                } else {
                    self.pending = Some(id);
                }
                Task::none()
            }
            Message::ResetOptions => {
                self.options = ConnectionOptions::default();
                if self.chosen.is_none() {
                    self.draft_options = self.options;
                }
                Task::none()
            }
            Message::OptionsToggle => {
                self.options_open = !self.options_open;
                Task::none()
            }
            Message::SetConnectionOption(which, on) => {
                self.options.set(which, on);
                if self.chosen.is_none() {
                    self.draft_options = self.options;
                }
                Task::none()
            }
            Message::SetResolution(size) => {
                self.options.resolution = size;
                if self.chosen.is_none() {
                    self.draft_options = self.options;
                }
                Task::none()
            }
            Message::Activate(id) => {
                self.choose(&id);
                self.connect_chosen()
            }
            Message::ConnectChosen => self.connect_chosen(),
            Message::NewFromBox => {
                let value = self.computer_box.trim().to_owned();
                self.edit_computer(
                    None,
                    false,
                    if crate::endpoint::parse(&value).is_ok() {
                        &value
                    } else {
                        ""
                    },
                )
            }
            Message::EditChosen => match self.chosen.clone() {
                Some(id) => self.edit_computer(Some(&id), false, ""),
                None => Task::none(),
            },
            Message::ShowPage(page) => self.show_page(page),
            Message::FilterInput(value) | Message::FilterPaste(value) => {
                self.filter = value;
                self.pending = None;
                operation::snap_to(MAIN_SCROLL, operation::RelativeOffset::START)
            }
            Message::FilterSubmit => {
                let value = self.filter.trim().to_owned();
                if self.page == Page::Open {
                    return Task::none();
                }
                if self.pending.is_some() {
                    return self.update(Message::SelectComputer);
                }
                let rows = self.library_rows();
                let exact = rows
                    .iter()
                    .find(|p| p.address.eq_ignore_ascii_case(&value) || p.name.eq_ignore_ascii_case(&value));
                let prefix = if looks_like_address(&value) { None } else { rows.first() };
                if let Some(p) = exact.or(prefix) {
                    self.pending = Some(p.id.clone());
                    return self.update(Message::SelectComputer);
                }
                if looks_like_address(&value) && self.page == Page::Computers {
                    self.edit_computer(None, true, &value)
                } else {
                    Task::none()
                }
            }
            Message::SelectComputer => {
                if let Some(id) = self.pending.take() {
                    self.choose(&id);
                    self.quick_query.clear();
                    return self.show_page(Page::Quick);
                }
                Task::none()
            }
            Message::ToggleFavourite(id) => {
                let Some(mut p) = self.profile(&id).cloned() else {
                    return Task::none();
                };
                p.favorite = !p.favorite;
                match self.backend.save_profile(p) {
                    Ok((library, _)) => {
                        self.library = library;
                        if self.page == Page::Favourites && self.pending.as_deref() == Some(&id) {
                            self.pending = None;
                        }
                        Task::none()
                    }
                    Err(error) => self.notify(error),
                }
            }
            Message::NewComputer => self.edit_computer(None, false, ""),
            Message::RowPressed(id) => {
                if self.live_for(&id).is_some() {
                    Task::none()
                } else {
                    self.prompt_password(&id, None, false)
                }
            }
            Message::Disconnect(session) => {
                self.ask_disconnect(&session);
                Task::none()
            }
            Message::Edit(id) => self.edit_computer(Some(&id), false, ""),
            Message::FormName(v) => {
                self.with_form(|f| f.name = v);
                Task::none()
            }
            Message::FormAddress(v) => self.edit_form_credentials(|form| form.address = v),
            Message::FormUsername(v) => self.edit_form_credentials(|form| form.username = v),
            Message::FormConnectionOption(which, on) => {
                self.with_form(|form| form.options.set(which, on));
                Task::none()
            }
            Message::FormResolution(size) => {
                self.with_form(|form| form.options.resolution = size);
                Task::none()
            }
            Message::FormFavourite(favourite) => {
                self.with_form(|form| form.favourite = favourite);
                Task::none()
            }
            Message::FormForgetPassword => self.forget_form_password(),
            Message::FormSave => self.save_computer(),
            Message::FormRemove => {
                let Some(Dialog::Computer(ComputerForm { editing: Some(id), .. })) = self.dialogs.pop() else {
                    return Task::none();
                };
                self.dialogs.push(Dialog::Confirm(Confirm {
                    title: "Remove this computer?".into(),
                    text: "Only the saved connection is removed. The remote computer is not changed.".into(),
                    yes: "Remove",
                    action: Confirmed::Remove(id),
                }));
                Task::none()
            }
            Message::PasswordInput(v) => {
                if let Some(Dialog::Password(f)) = self.dialogs.last_mut() {
                    f.lookup = None;
                    f.password = v;
                }
                Task::none()
            }
            Message::PasswordFullscreen(on) => {
                if let Some(Dialog::Password(f)) = self.dialogs.last_mut() {
                    f.lookup = None;
                    f.fullscreen = on;
                }
                Task::none()
            }
            Message::PasswordRemember(on) => {
                if let Some(Dialog::Password(f)) = self.dialogs.last_mut() {
                    f.lookup = None;
                    f.remember = on;
                }
                Task::none()
            }
            Message::PasswordSubmit => {
                if matches!(self.dialogs.last(), Some(Dialog::Password(f)) if f.password.is_empty()) {
                    return Task::none();
                }
                self.submit_password()
            }
            Message::PasswordLoaded {
                request,
                credentials,
                result,
            } => self.password_loaded(request, &credentials, result),
            Message::PasswordPresence {
                request,
                credentials,
                result,
            } => {
                self.password_presence(request, &credentials, result);
                Task::none()
            }
            Message::PasswordStored { credentials, result } => self.password_stored(credentials, result),
            Message::PasswordForgotten {
                request,
                credentials,
                result,
            } => self.password_forgotten(request, &credentials, result),
            Message::ConfirmYes => {
                let Some(Dialog::Confirm(confirm)) = self.dialogs.pop() else {
                    return Task::none();
                };
                match confirm.action {
                    Confirmed::Disconnect(id) => {
                        self.close_session(&id);
                        Task::none()
                    }
                    Confirmed::Remove(id) => {
                        let credentials = self.profile(&id).map(Credentials::from);
                        let library = match self.backend.delete_profile(&id) {
                            Ok(library) => library,
                            Err(error) => return self.notify(error),
                        };
                        if self.chosen.as_deref() == Some(id.as_str()) {
                            self.chosen = None;
                            self.computer_box.clear();
                            self.quick_query.clear();
                            self.options = self.draft_options;
                        }
                        self.library = library;
                        if self.pending.as_deref() == Some(&id) {
                            self.pending = None;
                        }
                        self.resync();
                        credentials.map_or_else(Task::none, |key| self.forget_credentials(key, None))
                    }
                    Confirmed::Install => self.install_update(true),
                    Confirmed::Quit => self.quit(),
                }
            }
            Message::CloseDialog => {
                self.host.shortcut_microphone = false;
                self.host.hide_sign_in();
                self.host.pass = Secret::default();
                self.dialogs.pop();
                Task::none()
            }
            Message::OpenSharing => {
                if !self.dialogs.is_empty() {
                    return Task::none();
                }
                self.dialogs.push(Dialog::Sharing);
                self.refresh_host()
            }
            Message::OpenSettings => {
                if !self.dialogs.iter().any(|d| matches!(d, Dialog::Settings)) {
                    self.dialogs.push(Dialog::Settings);
                }
                Task::batch([self.refresh_host(), self.refresh_audio()])
            }
            Message::ToggleDetails(details) => {
                if let Some(i) = self.details.iter().position(|d| *d == details) {
                    self.details.remove(i);
                } else {
                    self.details.push(details);
                }
                Task::none()
            }
            Message::SetDark(dark) => match self.save_preferences(|p| p.dark = dark) {
                Ok(()) => Task::none(),
                Err(error) => self.notify(error),
            },
            Message::RefreshAudio => self.refresh_audio(),
            Message::AudioDevices(devices) => {
                self.audio_busy = false;
                self.audio_devices = devices;
                Task::none()
            }
            Message::AudioOutput(id) => self.save_audio(|audio| audio.output = id),
            Message::AudioInput(id) => self.save_audio(|audio| audio.input = id),
            Message::AudioBuffer(buffer) => self.save_audio(|audio| audio.buffer = buffer),
            Message::LoginSwitch(on) => self.login_switch(on),
            Message::LoginChanged(on, Ok(status)) => self.login_changed(on, status),
            Message::HostReveal(target) => self.show_sign_in(target),
            Message::HostRevealed(id, target, result) => self.sign_in_loaded(id, target, result),
            Message::HostHide(id) => {
                if self.host.reveal_id == id {
                    self.host.hide_sign_in();
                }
                Task::none()
            }
            Message::HostFocus(focused) => {
                self.host.unfocused = !focused;
                if !focused {
                    self.command_held = false;
                    self.host.shortcut_microphone = false;
                }
                // A system authorization prompt temporarily takes focus.
                // Never leave a visible password behind another window.
                if !focused && self.host.revealed.is_some() {
                    self.host.hide_sign_in();
                }
                Task::none()
            }
            Message::HostAddress(ip) => {
                if !self.host.busy
                    && let Some(status) = self.host.status.as_mut()
                    && status.addresses.contains(&ip)
                {
                    self.host.selected_address = Some(ip);
                    status.address = Some(ip);
                }
                Task::none()
            }
            Message::HostCopyAddress(_) if self.host.busy => Task::none(),
            Message::HostCopyAddress(target) => self
                .host
                .status
                .as_ref()
                .and_then(|s| s.endpoint(target))
                .map_or_else(Task::none, iced::clipboard::write),
            Message::HostShortcutMicrophone(request) => {
                self.host.shortcut_microphone = request
                    && !self.host.busy
                    && !self.host.unfocused
                    && self
                        .host
                        .status
                        .as_ref()
                        .is_some_and(|s| s.offers_microphone(host::Target::Desktop));
                Task::none()
            }
            Message::HostSaveShortcut(target) => self.save_shortcut(target),
            Message::HostRefresh => self.refresh_host(),
            Message::HostLoaded(status) | Message::HostConfigured(Ok(status)) => {
                self.host_loaded(status);
                Task::none()
            }
            Message::HostEnabled(Ok(status)) => {
                let on = status.desktop.is_some();
                self.host_loaded(status);
                self.notify(if on {
                    "Sharing is on. Windows can connect to this desktop."
                } else {
                    "Sharing did not start. Open GNOME\u{2019}s Remote Desktop settings to check."
                })
            }
            Message::HostDisabled(Ok(status)) => {
                let still_on = status.sharing;
                let checked = status.available;
                self.host_loaded(status);
                self.notify(if still_on {
                    "Sharing is still on. Open GNOME\u{2019}s Remote Desktop settings to check."
                } else if !checked {
                    "Could not confirm that sharing is off. Open GNOME\u{2019}s Remote Desktop settings to check."
                } else {
                    "Sharing is off."
                })
            }
            Message::HostEnabled(Err(e))
            | Message::HostDisabled(Err(e))
            | Message::HostConfigured(Err(e))
            | Message::LoginChanged(_, Err(e)) => {
                self.host.busy = false;
                Task::batch([self.notify(e), self.refresh_host()])
            }
            Message::HostSwitch(on) => {
                if self.host.busy {
                    return Task::none();
                }
                let Some(status) = self.host.status.clone().filter(|s| s.available) else {
                    return Task::none();
                };
                if !on {
                    if !status.sharing {
                        return Task::none();
                    }
                    self.host.hide_sign_in();
                    self.host.busy = true;
                    return Task::perform(
                        async {
                            tokio::task::spawn_blocking(|| host::disable().map(|()| host::status()))
                                .await
                                .unwrap_or_else(|e| Err(e.to_string()))
                        },
                        Message::HostDisabled,
                    );
                }
                if !status.can_enable() {
                    return Task::none();
                }
                if !status.credentials {
                    return self.update(Message::HostSubmit);
                }
                self.enable_host(String::new())
            }
            Message::HostMode(mode) => {
                if self.host.busy
                    || self.host.mode == Some(mode)
                    || (mode == host::Mode::Extend && self.host.status.as_ref().is_some_and(|s| s.mirror_only))
                {
                    return Task::none();
                }
                if self.host.status.as_ref().is_some_and(|s| s.sharing) {
                    self.configure_desktop(move || host::set_mode(mode))
                } else {
                    self.host.mode = Some(mode);
                    Task::none()
                }
            }
            Message::HostControl(allow) => {
                if self
                    .host
                    .status
                    .as_ref()
                    .and_then(|s| s.desktop.as_ref())
                    .is_some_and(|l| l.view_only == allow)
                {
                    self.configure_desktop(move || host::set_control(allow))
                } else {
                    Task::none()
                }
            }
            Message::HostUser(v) => {
                self.host.user = v;
                Task::none()
            }
            Message::HostPass(v) => {
                self.host.pass = v;
                Task::none()
            }
            Message::HostSubmit => {
                let user = self.host.user.trim().to_owned();
                if self.host.busy || !self.host.needs_credentials() || user.is_empty() {
                    return Task::none();
                }
                self.enable_host(user)
            }
            Message::HostOpenSettings => match host::open_settings() {
                Ok(()) => Task::none(),
                Err(e) => self.notify(e),
            },
            Message::Notify(text) => self.notify(text),
            Message::DismissToast => {
                self.toast = None;
                Task::none()
            }
            Message::ToastExpired(seq) => {
                if self.toast.as_ref().is_some_and(|t| t.seq == seq) {
                    self.toast = None;
                }
                Task::none()
            }
        }
    }
    fn settings_shortcut(&self, previous: &str, value: &str) -> bool {
        self.command_held && value.matches(',').count() > previous.matches(',').count()
    }

    fn key(&mut self, key: Key, modifiers: keyboard::Modifiers) -> Task<Message> {
        match shortcut(&key, modifiers) {
            Some(Shortcut::Escape) => {
                if !self.dialogs.is_empty() {
                    return self.update(Message::CloseDialog);
                }
                if self.page != Page::Quick {
                    return self.show_page(Page::Quick);
                }
                if self.options_open {
                    self.options_open = false;
                } else {
                    self.quick_query.clear();
                }
                Task::none()
            }
            Some(Shortcut::Tab) => {
                if modifiers.shift() {
                    operation::focus_previous()
                } else {
                    operation::focus_next()
                }
            }
            Some(Shortcut::NewComputer) if self.dialogs.is_empty() => self.edit_computer(None, false, ""),
            Some(Shortcut::Settings) if self.dialogs.is_empty() => self.update(Message::OpenSettings),
            _ => Task::none(),
        }
    }

    pub fn subscription(&self) -> Subscription<Message> {
        Subscription::batch([
            self.backend
                .watch()
                .map_or_else(Subscription::none, |watch| watch.subscription().map(|()| Message::Tick)),
            window::close_requests().map(|_| Message::CloseRequested),
            event::listen_with(|event, _status, _window| match event {
                iced::Event::Keyboard(keyboard::Event::ModifiersChanged(modifiers)) => {
                    Some(Message::CommandHeld(modifiers.command()))
                }
                iced::Event::Window(window::Event::Unfocused) => Some(Message::HostFocus(false)),
                iced::Event::Window(window::Event::Focused) => Some(Message::HostFocus(true)),
                // Even a no-op message makes iced rebuild the view.
                iced::Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) => {
                    shortcut(&key, modifiers).map(|_| Message::Key(key, modifiers))
                }
                _ => None,
            }),
        ])
    }
}

pub const WINDOW_SIZE: Size = Size::new(500.0, 530.0);
pub fn window_settings() -> window::Settings {
    window::Settings {
        size: WINDOW_SIZE,
        position: window::Position::Centered,
        resizable: true,
        min_size: Some(Size::new(460.0, 420.0)),
        decorations: !crate::view::undecorated(),
        exit_on_close_request: false,
        icon: window_icon(),
        // Matches StartupWMClass in io.winrdp.Next.desktop, so the dock shows the app icon.
        platform_specific: window::settings::PlatformSpecific {
            application_id: "winrdp-next".into(),
            ..Default::default()
        },
        ..window::Settings::default()
    }
}

/// The app icon, for window managers that read it from the window (X11 `_NET_WM_ICON`).
fn window_icon() -> Option<window::Icon> {
    let decoder = png::Decoder::new(std::io::Cursor::new(
        include_bytes!("../../packaging/icons/64.png").as_slice(),
    ));
    let mut reader = decoder.read_info().ok()?;
    let mut rgba = vec![0; reader.output_buffer_size()?];
    let frame = reader.next_frame(&mut rgba).ok()?;
    rgba.truncate(frame.buffer_size());
    window::icon::from_rgba(rgba, frame.width, frame.height).ok()
}

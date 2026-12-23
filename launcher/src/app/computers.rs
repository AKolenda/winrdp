// SPDX-License-Identifier: AGPL-3.0-only
//! Computer selection, connection-option drafts and saved-computer editing.
use iced::Task;
use iced::widget::{Id, operation};

use crate::backend::Credentials;
use crate::library::Profile;

use super::{
    App, ComputerForm, ConnectionOptions, Dialog, FORM_NAME, FORM_USERNAME, Message, Page, Session, by_recent,
    looks_like_address,
};

impl App {
    pub fn profile(&self, id: &str) -> Option<&Profile> {
        self.library.get(id)
    }
    pub fn live_for(&self, profile_id: &str) -> Option<&Session> {
        self.sessions.iter().find(|s| s.profile_id == profile_id)
    }
    pub(super) fn profile_by_name(&self, v: &str) -> Option<&Profile> {
        let q = v.trim().to_lowercase();
        self.library
            .computers
            .iter()
            .find(|p| p.name.to_lowercase() == q || p.address.to_lowercase() == q)
    }
    /// A typed prefix that narrows the saved computers to exactly one counts as choosing it.
    fn sole_match(&self, value: &str) -> Option<&Profile> {
        let q = value.trim().to_lowercase();
        if q.is_empty() || looks_like_address(&q) {
            return None;
        }
        let mut hits = self
            .library
            .computers
            .iter()
            .filter(|p| p.name.to_lowercase().contains(&q) || p.address.to_lowercase().contains(&q));
        let first = hits.next()?;
        hits.next().is_none().then_some(first)
    }
    /// The saved computer the Computer box currently means, if any.
    pub fn simple_match(&self) -> Option<&Profile> {
        let value = self.computer_box.trim();
        let chosen = self
            .chosen
            .as_deref()
            .and_then(|id| self.profile(id))
            .filter(|p| p.name == value || p.address == value);
        chosen
            .or_else(|| self.profile_by_name(value))
            .or_else(|| self.sole_match(value))
    }
    pub fn can_connect_simple(&self) -> bool {
        self.simple_match().is_some() || crate::endpoint::parse(self.computer_box.trim()).is_ok()
    }
    pub fn recent(&self) -> Vec<&Profile> {
        let query = self.quick_query.as_str();
        let mut items: Vec<_> = self
            .library
            .computers
            .iter()
            .filter(|p| {
                query.is_empty() || p.name.to_lowercase().contains(query) || p.address.to_lowercase().contains(query)
            })
            .collect();
        items.sort_by(|a, b| by_recent(a, b));
        items
    }

    pub fn library_rows(&self) -> Vec<&Profile> {
        let query = self.filter.trim().to_lowercase();
        let mut items: Vec<_> = self
            .library
            .computers
            .iter()
            .filter(|p| self.page != Page::Favourites || p.favorite)
            .filter(|p| {
                [&p.name, &p.address, &p.username]
                    .iter()
                    .any(|v| v.to_lowercase().contains(&query))
            })
            .collect();
        items.sort_by_cached_key(|p| p.name.to_lowercase());
        items
    }

    /// Keeps the Quick connect choice consistent with the library after it changes.
    pub(super) fn resync(&mut self) {
        if self.chosen.as_deref().is_some_and(|id| self.profile(id).is_none()) {
            self.chosen = None;
        }
        self.sync_simple();
    }
    /// Follows the Computer box: a saved computer it names becomes the chosen one and brings its
    /// options; when it stops naming one, the options set for a new computer come back.
    pub(super) fn sync_simple(&mut self) {
        let matched = self
            .simple_match()
            .map(|p| (p.id.clone(), ConnectionOptions::from_profile(p)));
        match matched {
            Some((id, options)) if self.chosen.as_deref() != Some(id.as_str()) => {
                self.chosen = Some(id);
                self.options = options;
            }
            Some(_) => {}
            None => {
                if self.chosen.take().is_some() {
                    self.options = self.draft_options;
                }
            }
        }
    }
    pub(super) fn choose(&mut self, id: &str) {
        let Some(p) = self.profile(id) else { return };
        let address = p.address.clone();
        if self.chosen.as_deref() != Some(id) {
            self.options = ConnectionOptions::from_profile(p);
            self.chosen = Some(id.to_owned());
        }
        self.computer_box = address;
    }
    // ---------- computer dialog ----------
    pub(super) fn edit_computer(&mut self, id: Option<&str>, fresh: bool, address: &str) -> Task<Message> {
        let existing = id.and_then(|id| self.profile(id)).cloned();
        let request = self.credential_request();
        let mut form = ComputerForm {
            editing: existing.as_ref().map(|p| p.id.clone()),
            connect_after: fresh,
            title: if fresh {
                "Finish this computer"
            } else if existing.is_some() {
                "Edit computer"
            } else {
                "New computer"
            },
            name: String::new(),
            address: address.to_owned(),
            username: String::new(),
            options: ConnectionOptions::default(),
            favourite: false,
            saved_password: false,
            keyring_request: request,
            error: None,
        };
        if let Some(p) = &existing {
            // Older quick connections stored the address as their generated display name.
            form.name = if fresh && p.name == p.address {
                String::new()
            } else {
                p.name.clone()
            };
            form.address = p.address.clone();
            form.username = p.username.clone();
            form.options = if self.page == Page::Quick && self.chosen.as_ref() == Some(&p.id) {
                self.options
            } else {
                ConnectionOptions::from_profile(p)
            };
            form.favourite = p.favorite;
        } else if self.page == Page::Quick && (fresh || !address.is_empty()) {
            form.options = self.options;
        }
        self.dialogs.push(Dialog::Computer(form));
        Task::batch([
            operation::focus(Id::new(if fresh { FORM_USERNAME } else { FORM_NAME })),
            self.check_form_password(),
        ])
    }

    pub(super) fn edit_form_credentials(&mut self, edit: impl FnOnce(&mut ComputerForm)) -> Task<Message> {
        let Some(Dialog::Computer(form)) = self.dialogs.last_mut() else {
            return Task::none();
        };
        let previous = (form.address.trim().to_owned(), form.username.trim().to_owned());
        edit(form);
        form.error = None;
        if form.address.trim() == previous.0 && form.username.trim() == previous.1 {
            return Task::none();
        }
        form.saved_password = false;
        let request = self.credential_request();
        self.with_form(|form| form.keyring_request = request);
        // Returning to the saved identity makes Forget available again after a fresh lookup.
        self.check_form_password()
    }

    fn check_form_password(&mut self) -> Task<Message> {
        let Some(Dialog::Computer(form)) = self.dialogs.last() else {
            return Task::none();
        };
        let Some(credentials) = form
            .editing
            .as_deref()
            .and_then(|id| self.profile(id))
            .map(Credentials::from)
        else {
            return Task::none();
        };
        if !form.matches_credentials(&credentials) {
            return Task::none();
        }
        let request = form.keyring_request;
        Task::perform(self.backend.has_saved_password(&credentials), move |result| {
            Message::PasswordPresence {
                request,
                credentials,
                result,
            }
        })
    }

    pub(super) fn save_computer(&mut self) -> Task<Message> {
        let Some(Dialog::Computer(form)) = self.dialogs.last() else {
            return Task::none();
        };
        let previous = form.editing.as_deref().and_then(|id| self.profile(id)).cloned();
        let address = form.address.trim().to_owned();
        // A remembered password belongs to one account on one computer.
        let moved = previous
            .as_ref()
            .filter(|p| p.address != address || p.username != form.username.trim())
            .map(Credentials::from);
        let mut profile = previous.unwrap_or_else(Profile::draft);
        profile.name = match form.name.trim() {
            "" => address.chars().take(100).collect(),
            name => name.to_owned(),
        };
        profile.address = address;
        profile.username = form.username.trim().to_owned();
        profile.favorite = form.favourite;
        let saved_options = form.options;
        saved_options.apply_to_profile(&mut profile);
        let connect_after = form.connect_after && !profile.username.is_empty();
        match self.backend.save_profile(profile) {
            Ok((library, saved)) => {
                self.library = library;
                self.dialogs.pop();
                let forget = moved.map_or_else(Task::none, |key| self.forget_credentials(key, None));
                // Editing the selected computer also refreshes its Quick connect options.
                // Leave another computer's unsaved selection and options alone.
                if self.page == Page::Quick || self.chosen.as_deref() == Some(saved.as_str()) {
                    self.choose(&saved);
                    self.options = saved_options;
                    self.quick_query.clear();
                }
                if self.page != Page::Quick {
                    self.pending = Some(saved.clone());
                    self.filter.clear();
                    self.page = Page::Computers;
                }
                self.resync();
                if connect_after {
                    return Task::batch([forget, self.prompt_password(&saved, None, false)]);
                }
                forget
            }
            Err(e) => {
                if let Some(Dialog::Computer(form)) = self.dialogs.last_mut() {
                    form.error = Some(e);
                }
                Task::none()
            }
        }
    }

    pub(super) fn forget_form_password(&mut self) -> Task<Message> {
        let Some(Dialog::Computer(form)) = self.dialogs.last() else {
            return Task::none();
        };
        let Some(credentials) = form
            .editing
            .as_deref()
            .and_then(|id| self.profile(id))
            .map(Credentials::from)
        else {
            return Task::none();
        };
        if !form.saved_password || !form.matches_credentials(&credentials) {
            return Task::none();
        }
        let request = self.credential_request();
        self.with_form(|form| form.keyring_request = request);
        self.forget_credentials(credentials, Some(request))
    }

    pub(super) fn forget_credentials(&mut self, credentials: Credentials, request: Option<u64>) -> Task<Message> {
        for session in &mut self.sessions {
            if session.credentials == credentials {
                session.to_remember = None;
                session.remembered = false;
            }
        }
        Task::perform(self.backend.forget_password(&credentials), move |result| {
            Message::PasswordForgotten {
                request,
                credentials,
                result,
            }
        })
    }

    pub(super) fn password_presence(&mut self, request: u64, credentials: &Credentials, result: Result<bool, String>) {
        if !self.current_credentials(credentials) {
            return;
        }
        if let Some(Dialog::Computer(form)) = self.dialogs.last_mut()
            && form.keyring_request == request
            && form.matches_credentials(credentials)
        {
            // An unavailable keyring leaves the dialog usable, without a Forget button.
            form.saved_password = result.unwrap_or(false);
        }
    }

    pub(super) fn password_forgotten(
        &mut self,
        request: Option<u64>,
        credentials: &Credentials,
        result: Result<(), String>,
    ) -> Task<Message> {
        if result.is_ok() {
            self.refused_passwords.remove(credentials);
        }
        let Some(request) = request else {
            return match result {
                Ok(()) => Task::none(),
                Err(error) => self.notify(format!("The remembered password could not be forgotten. {error}")),
            };
        };
        if !self.current_credentials(credentials)
            || !matches!(self.dialogs.last(), Some(Dialog::Computer(form))
                if form.keyring_request == request && form.matches_credentials(credentials))
        {
            return Task::none();
        }
        match result {
            Ok(()) => {
                self.with_form(|form| form.saved_password = false);
                self.notify("The remembered password was forgotten.")
            }
            Err(e) => {
                if let Some(Dialog::Computer(form)) = self.dialogs.last_mut() {
                    form.error = Some(e);
                }
                Task::none()
            }
        }
    }

    pub(super) fn with_form(&mut self, edit: impl FnOnce(&mut ComputerForm)) {
        if let Some(Dialog::Computer(form)) = self.dialogs.last_mut() {
            edit(form);
            form.error = None;
        }
    }
}

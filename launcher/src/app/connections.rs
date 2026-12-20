// SPDX-License-Identifier: AGPL-3.0-only
//! Sign-in, session lifecycle and the status reported by desktop processes.
use iced::Task;
use iced::widget::{Id, operation};

use crate::backend::{Credentials, Ended};
use crate::library::Profile;

use super::{
    App, Confirm, Confirmed, ConnectionOptions, Dialog, Message, PASSWORD, PasswordForm, Secret, Session, SessionState,
};

enum PasswordUse {
    Once,
    Remember,
    FromKeyring,
}

impl App {
    pub fn password_dialog(&self) -> Option<&PasswordForm> {
        self.dialogs
            .iter()
            .find_map(|d| if let Dialog::Password(f) = d { Some(f) } else { None })
    }

    pub(super) fn connect_chosen(&mut self) -> Task<Message> {
        let value = self.computer_box.trim().to_owned();
        let Some(mut profile) = self.simple_match().cloned() else {
            if crate::endpoint::parse(&value).is_ok() {
                return self.edit_computer(None, true, &value);
            }
            return Task::none();
        };
        if self.live_for(&profile.id).is_some() {
            return Task::none();
        }
        // The options panel edits this connection; keep the profile in step.
        self.quick_query.clear();
        let profile_id = profile.id.clone();
        if ConnectionOptions::from_profile(&profile) != self.options {
            self.options.apply_to_profile(&mut profile);
            match self.backend.save_profile(profile) {
                Ok((library, _)) => self.library = library,
                // Sign-in uses the saved profile. Continuing here would silently restore
                // the old clipboard, audio or other options after the user changed them.
                Err(error) => return self.notify(error),
            }
        }
        self.prompt_password(&profile_id, None, false)
    }

    // ---------- connecting ----------
    /// `refused` is the sentence the computer gave for the previous attempt, shown
    /// above the box so a retyped password lands in a dialog that says what went wrong.
    /// `remember` starts the box with Remember ticked, for a remembered password that
    /// was just refused. Without a refusal, a remembered password connects straight away.
    pub(super) fn prompt_password(&mut self, id: &str, refused: Option<String>, remember: bool) -> Task<Message> {
        let Some(p) = self.profile(id).cloned() else {
            return Task::none();
        };
        if p.username.is_empty() {
            return self.edit_computer(Some(id), true, "");
        }
        // A refusal can land while the user is already typing into a dialog for another
        // computer. Re-pointing that dialog would send the password they are typing to
        // a different host, so report the refusal and leave the open dialog alone.
        if self.password_dialog().is_some() {
            return match refused {
                Some(r) => self.notify(format!("{}: {r}", p.name)),
                None => Task::none(),
            };
        }
        let credentials = Credentials::from(&p);
        let previously_refused = self.refused_passwords.contains(&credentials);
        let lookup = (refused.is_none() && !previously_refused).then(|| self.credential_request());
        let task = lookup.map_or_else(Task::none, |request| {
            let credentials = credentials.clone();
            Task::perform(self.backend.saved_password(&credentials), move |result| {
                Message::PasswordLoaded {
                    request,
                    credentials,
                    result: result.map(|password| password.map(Secret::from)),
                }
            })
        });
        self.dialogs.push(Dialog::Password(PasswordForm {
            profile: p.id.clone(),
            credentials,
            lookup,
            title: format!("Connect to {}", p.name),
            account: format!("{} at {}", p.username, p.address),
            error: refused,
            password: Secret::default(),
            fullscreen: p.fullscreen,
            remember: remember || previously_refused,
        }));
        Task::batch([operation::focus(Id::new(PASSWORD)), task])
    }

    pub(super) fn password_loaded(
        &mut self,
        request: u64,
        credentials: &Credentials,
        result: Result<Option<Secret>, String>,
    ) -> Task<Message> {
        let Some(index) = self.dialogs.iter().position(|dialog| {
            matches!(dialog, Dialog::Password(form) if form.lookup == Some(request) && form.credentials == *credentials)
        }) else { return Task::none() };
        if let Dialog::Password(form) = &mut self.dialogs[index] {
            form.lookup = None;
        }
        // Cancellation, typing and an intervening edit must never send a late secret.
        if self.quitting || index + 1 != self.dialogs.len() || !self.current_credentials(credentials) {
            return Task::none();
        }
        let Ok(Some(password)) = result else {
            return Task::none();
        };
        let Some(profile) = self.profile(&credentials.profile_id).cloned() else {
            return Task::none();
        };
        self.dialogs.remove(index);
        match self.start_session(&profile, password, profile.fullscreen, PasswordUse::FromKeyring) {
            Ok(()) => Task::none(),
            Err(error) => self.notify(error),
        }
    }
    pub(super) fn submit_password(&mut self) -> Task<Message> {
        let Some(index) = self.dialogs.iter().rposition(|d| matches!(d, Dialog::Password(_))) else {
            return Task::none();
        };
        let Dialog::Password(form) = self.dialogs.remove(index) else {
            unreachable!()
        };
        let Some(p) = self.profile(&form.profile).cloned() else {
            return Task::none();
        };
        if Credentials::from(&p) != form.credentials {
            return self.notify("The computer changed. Connect again to confirm its address and account.");
        }
        let choice = if form.remember {
            PasswordUse::Remember
        } else {
            PasswordUse::Once
        };
        match self.start_session(&p, form.password, form.fullscreen, choice) {
            Ok(()) => Task::none(),
            Err(error) => self.notify(error),
        }
    }
    pub(super) fn password_stored(&mut self, credentials: Credentials, result: Result<(), String>) -> Task<Message> {
        match result {
            Ok(()) if !self.current_credentials(&credentials) => self.forget_credentials(credentials, None),
            Ok(()) => {
                self.refused_passwords.remove(&credentials);
                Task::none()
            }
            Err(error) => self.notify(format!("The password was not remembered. {error}")),
        }
    }

    fn start_session(
        &mut self,
        p: &Profile,
        password: Secret,
        fullscreen: bool,
        choice: PasswordUse,
    ) -> Result<(), String> {
        let session = self
            .backend
            .launch(p, password.as_str(), fullscreen, &self.library.preferences.audio)?;
        self.sessions.push(Session {
            id: session,
            name: p.name.clone(),
            profile_id: p.id.clone(),
            state: SessionState::Connecting,
            transport: None,
            stamped: false,
            credentials: Credentials::from(p),
            remembered: !matches!(choice, PasswordUse::Once),
            to_remember: matches!(choice, PasswordUse::Remember).then_some(password),
        });
        Ok(())
    }
    /// "Last opened" means the computer actually answered. Stamping it at launch put a
    /// refused sign-in at the top of the Recent list and claimed it had been opened.
    fn stamp_connected(&mut self, index: usize) -> Task<Message> {
        let session = &mut self.sessions[index];
        if session.stamped {
            return Task::none();
        }
        session.stamped = true;
        let credentials = session.credentials.clone();
        let pending = session.to_remember.take();
        if self.profile(&credentials.profile_id).map(Credentials::from).as_ref() != Some(&credentials) {
            return Task::none();
        }
        self.library = match self.backend.record_connection(&credentials) {
            Ok(library) => library,
            Err(e) => return self.notify(e),
        };
        let Some(profile) = self
            .library
            .get(&credentials.profile_id)
            .filter(|p| Credentials::from(*p) == credentials)
        else {
            self.resync();
            return Task::none();
        };
        pending.map_or_else(Task::none, |password| {
            Task::perform(self.backend.save_password(profile, password.as_str()), move |result| {
                Message::PasswordStored { credentials, result }
            })
        })
    }
    /// A desktop window that closed by itself. The session publishes why it stopped;
    /// without this a mistyped password just closed the window and said nothing.
    fn report_end(&mut self, session: Option<Session>, ended: &Ended) -> Task<Message> {
        let name = session
            .as_ref()
            .map_or_else(|| "The desktop".to_owned(), |s| s.name.clone());
        if let Some(report) = ended.report.as_ref().filter(|r| r.state == "ended") {
            return self.notify(format!("{name}: {}", report.message));
        }
        let Some(failure) = ended.report.as_ref().filter(|r| r.state == "failed") else {
            // No word from the session at all: it stopped before it could report.
            if let Some(s) = &session
                && ended.report.is_none()
                && s.state != SessionState::Connected
            {
                return self.notify(format!("{name} closed before the desktop opened. See the session log."));
            }
            // It reported, but then stopped on a signal or a non-zero exit rather than a
            // clean close: say so instead of letting the window vanish without a word.
            if session.is_some() && ended.code != Some(0) {
                return self.notify(format!("{name} stopped unexpectedly. See the session log."));
            }
            return Task::none();
        };
        let retry = failure.reason == "credentials";
        let detail = if !retry && failure.reason != "account" && !failure.detail.is_empty() {
            format!("\n{}", failure.detail)
        } else {
            String::new()
        };
        let toast = self.notify(format!("{name}: {}{detail}", failure.message));
        match session {
            Some(s) if retry && self.current_credentials(&s.credentials) => {
                if s.remembered && s.to_remember.is_none() && !s.stamped {
                    self.refused_passwords.insert(s.credentials);
                }
                Task::batch([
                    toast,
                    self.prompt_password(&s.profile_id, Some(failure.message.clone()), s.remembered),
                ])
            }
            _ => toast,
        }
    }
    pub(super) fn poll(&mut self) -> Task<Message> {
        let status = self.backend.poll();
        let mut tasks = Vec::new();
        for ended in &status.ended {
            let Some(index) = self.sessions.iter().position(|s| s.id == ended.session) else {
                continue;
            };
            let session = self.sessions.remove(index);
            tasks.push(self.report_end(Some(session), ended));
        }
        for live in &status.live {
            let Some(index) = self.sessions.iter().position(|s| s.id == live.session) else {
                continue;
            };
            let session = &mut self.sessions[index];
            if session.transport.as_ref().map(|t| &t.label) != live.transport.as_ref().map(|t| &t.label) {
                session.transport = live.transport.clone();
                if session.transport.is_some() {
                    session.state = SessionState::Connected;
                }
            }
            if session
                .transport
                .as_ref()
                .is_some_and(|t| matches!(t.transport.as_str(), "tcp" | "udp"))
            {
                tasks.push(self.stamp_connected(index));
            }
        }
        Task::batch(tasks)
    }
    pub(super) fn close_session(&mut self, id: &str) {
        if let Some(index) = self.sessions.iter().position(|s| s.id == id) {
            self.backend.disconnect(id);
            self.sessions.remove(index);
        }
    }
    /// The Windows-style "are you sure" before a live desktop is dropped.
    pub(super) fn ask_disconnect(&mut self, id: &str) {
        let Some(s) = self.sessions.iter().find(|s| s.id == id) else {
            return;
        };
        if s.state != SessionState::Connected {
            self.close_session(id);
            return;
        }
        self.dialogs.push(Dialog::Confirm(Confirm {
            title: format!("Disconnect from {}?", s.name),
            text: "The remote session stays signed in on the computer. You can connect again to pick up where you left off.".into(),
            yes: "Disconnect", action: Confirmed::Disconnect(id.to_owned()),
        }));
    }
}

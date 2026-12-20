// SPDX-License-Identifier: AGPL-3.0-only
//! Keep sign-in details in memory only while the user asks to see them.
use std::time::Duration;

use iced::Task;

use super::{App, Dialog, Message};
use crate::host::{self, Target};

impl App {
    /// Mode and input permissions are independent. Neither action should
    /// re-enable a desktop that GNOME Settings has since switched off.
    pub(super) fn configure_desktop(
        &mut self,
        change: impl FnOnce() -> Result<(), String> + Send + 'static,
    ) -> Task<Message> {
        if self.host.busy || !self.host.status.as_ref().is_some_and(|s| s.sharing && !s.headless) {
            return Task::none();
        }
        self.host.hide_sign_in();
        self.host.busy = true;
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || change().map(|()| host::status()))
                    .await
                    .unwrap_or_else(|_| Err("Could not update the desktop sharing preferences.".into()))
            },
            Message::HostConfigured,
        )
    }

    pub(super) fn login_switch(&mut self, on: bool) -> Task<Message> {
        if self.host.busy
            || !self
                .host
                .status
                .as_ref()
                .is_some_and(|s| s.supports_login && s.login.is_some() != on)
        {
            return Task::none();
        }
        self.host.hide_sign_in();
        self.host.busy = true;
        let user = self.user.clone();
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || host::remote_login(on, &user).map(|()| host::status()))
                    .await
                    .unwrap_or_else(|_| Err("Could not finish the Remote Login request.".into()))
            },
            move |r| Message::LoginChanged(on, r),
        )
    }

    pub(super) fn login_changed(&mut self, on: bool, status: host::Status) -> Task<Message> {
        let port = |s: &host::Status| s.listener(Target::Desktop).map(|d| d.port);
        let old_port = self.host.status.as_ref().and_then(port);
        let new_port = port(&status);
        let confirmed = status.supports_login && on == status.login.is_some();
        self.host_loaded(status);
        if !confirmed {
            return self.notify("Could not confirm the Remote Login change. Refresh to check the listener.");
        }
        let state = if on {
            "Remote Login is on."
        } else {
            "Remote Login is off."
        };
        match (old_port, new_port) {
            (Some(old), Some(new)) if old != new => self.notify(format!(
                "{state}\nDesktop sharing moved to port {new}. Save a new .rdp file for the shared desktop."
            )),
            (Some(_), None) => self.notify(format!("{state}\nRefresh to check the desktop sharing address.")),
            _ if on => self.notify("Remote Login is on. Windows can reach the sign-in screen."),
            _ => self.notify(state),
        }
    }

    pub(super) fn show_sign_in(&mut self, target: Target) -> Task<Message> {
        if self.host.busy || self.host.unfocused || self.host.status.as_ref().and_then(|s| s.listener(target)).is_none()
        {
            return Task::none();
        }
        let was_visible = self.host.revealed.as_ref().is_some_and(|(which, _)| *which == target);
        self.host.hide_sign_in();
        if was_visible {
            return Task::none();
        }
        let id = self.host.reveal_id;
        self.host.busy = true;
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || host::sign_in(target))
                    .await
                    .unwrap_or_else(|_| Err("Could not read the Windows sign-in.".into()))
            },
            move |result| Message::HostRevealed(id, target, result),
        )
    }

    pub(super) fn sign_in_loaded(
        &mut self,
        id: u64,
        target: Target,
        result: Result<host::SignIn, String>,
    ) -> Task<Message> {
        self.host.busy = false;
        let settings = matches!(self.dialogs.last(), Some(Dialog::Settings | Dialog::Sharing));
        if !settings || self.host.unfocused || id != self.host.reveal_id {
            return Task::none();
        }
        match result {
            Ok(sign_in) => {
                self.host.revealed = Some((target, sign_in));
                Task::perform(tokio::time::sleep(Duration::from_secs(30)), move |()| {
                    Message::HostHide(id)
                })
            }
            Err(error) => self.notify(error),
        }
    }

    pub(super) fn save_shortcut(&mut self, target: Target) -> Task<Message> {
        let Some(status) = self.host.status.clone() else {
            return Task::none();
        };
        if self.host.busy || status.endpoint(target).is_none() {
            return Task::none();
        }
        let microphone = target == Target::Desktop && std::mem::take(&mut self.host.shortcut_microphone);
        Task::perform(
            async move {
                match tokio::task::spawn_blocking(move || host::save_shortcut(&status, target, microphone)).await {
                    Ok(Ok(path)) => format!("Saved {}. Open this file on Windows.", path.display()),
                    Ok(Err(error)) => error,
                    Err(_) => "Could not save the Windows shortcut.".into(),
                }
            },
            Message::Notify,
        )
    }
}

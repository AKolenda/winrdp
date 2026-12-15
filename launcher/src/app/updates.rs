// SPDX-License-Identifier: AGPL-3.0-only
//! Update preferences are separate from the saved computer library. Only the
//! version is cached for the UI. Installation always checks the release again.
use std::fs;
use std::time::{SystemTime, UNIX_EPOCH};

use iced::Task;
use semver::Version;
use serde::{Deserialize, Serialize};

use super::{App, Confirm, Confirmed, Dialog, Message};
use crate::{backend, updater};

#[derive(Default, Serialize, Deserialize)]
pub struct Updates {
    pub manual_only: bool,
    checked: u64,
    latest: Option<Version>,
    dismissed: Option<Version>,
    #[serde(skip)]
    pub state: State,
}

#[derive(Default)]
pub enum State {
    #[default]
    Idle,
    Checking,
    Failed(String),
    Installing,
    Installed,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

impl Updates {
    fn load() -> Self {
        fs::read(backend::config_dir().join("updates.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    // Serialize edits across launcher processes. Lock the directory because
    // persisting the temporary file replaces the updates.json inode.
    fn edit(&mut self, change: impl FnOnce(&mut Self)) -> anyhow::Result<()> {
        let dir = backend::config_dir();
        fs::create_dir_all(&dir)?;
        let lock = fs::File::open(&dir)?;
        lock.try_lock()?;
        let mut latest = Self::load();
        change(&mut latest);
        let file = tempfile::NamedTempFile::new_in(&dir)?;
        serde_json::to_writer(file.as_file(), &latest)?;
        file.persist(dir.join("updates.json"))?;
        latest.state = std::mem::take(&mut self.state);
        *self = latest;
        Ok(())
    }

    pub fn available(&self) -> Option<&Version> {
        let current = Version::parse(env!("CARGO_PKG_VERSION")).ok()?;
        self.latest
            .as_ref()
            .filter(|v| **v > current && v.pre.is_empty() && v.build.is_empty())
    }

    pub fn show_notice(&self) -> bool {
        self.available().is_some_and(|v| Some(v) != self.dismissed.as_ref())
    }

    pub fn status(&self) -> String {
        match &self.state {
            State::Checking => "Checking for updates…".into(),
            State::Failed(error) => error.clone(),
            State::Installing => "Verifying and installing…".into(),
            State::Installed => "Restart to finish updating.".into(),
            State::Idle if self.available().is_some() => "An update is available.".into(),
            State::Idle if self.latest.is_some() => "You’re up to date.".into(),
            State::Idle => "Check GitHub for a new release.".into(),
        }
    }
}

impl App {
    pub fn startup_updates(&mut self) -> Task<Message> {
        self.updates = Updates::load();
        let last = self.updates.checked;
        let time = now();
        if self.updates.manual_only || (last <= time && time - last < 86_400) {
            return Task::none();
        }
        self.check_updates()
    }

    pub(super) fn check_updates(&mut self) -> Task<Message> {
        if !matches!(self.updates.state, State::Idle | State::Failed(_)) {
            return Task::none();
        }
        self.updates.state = State::Checking;
        let _ = self.updates.edit(|u| {
            u.checked = now();
            if u.available().is_none() {
                u.latest = None;
            }
        });
        Task::perform(updater::check(), Message::UpdatesChecked)
    }

    pub(super) fn updates_checked(&mut self, result: Result<Version, String>) {
        match result {
            Ok(version) => {
                self.updates.state = State::Idle;
                if self.updates.edit(|u| u.latest = Some(version.clone())).is_err() {
                    self.updates.latest = Some(version);
                }
            }
            Err(error) => self.updates.state = State::Failed(error),
        }
    }

    pub(super) fn change_update_preferences(&mut self, change: impl FnOnce(&mut Updates)) -> Task<Message> {
        if self.updates.edit(change).is_err() {
            return self.notify("Couldn’t save update preferences.");
        }
        Task::none()
    }

    pub(super) fn dismiss_update(&mut self) -> Task<Message> {
        let version = self.updates.latest.clone();
        self.change_update_preferences(|u| u.dismissed = version)
    }

    pub(super) fn install_update(&mut self, confirmed: bool) -> Task<Message> {
        let Some(version) = self.updates.available().cloned() else {
            return Task::none();
        };
        if !self.sessions.is_empty()
            || !updater::packaged()
            || !matches!(self.updates.state, State::Idle | State::Failed(_))
        {
            return Task::none();
        }
        if !confirmed {
            self.dialogs.push(Dialog::Confirm(Confirm {
                title: format!("Install Win RDP {version}?"),
                text: "Approve the system prompt to download and install the update. You can restart Win RDP when it’s done.".into(),
                yes: "Install",
                action: Confirmed::Install,
            }));
            return Task::none();
        }
        self.updates.state = State::Installing;
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || updater::request_install(&version))
                    .await
                    .unwrap_or_else(|_| Err("Installer stopped unexpectedly.".into()))
            },
            Message::UpdateInstalled,
        )
    }

    pub(super) fn restart(&mut self) -> Task<Message> {
        if !matches!(self.updates.state, State::Installed) || !self.sessions.is_empty() {
            return Task::none();
        }
        match std::process::Command::new(updater::LAUNCHER).spawn() {
            Ok(_) => self.quit(),
            Err(_) => self.notify("Close and reopen Win RDP to finish updating."),
        }
    }
}

// SPDX-License-Identifier: AGPL-3.0-only
//! GNOME Remote Desktop exposes the same RDP interface on two buses.
//! Use the session bus for desktop sharing and the system bus for GDM.
//! Calls run on the launcher's blocking pool. Never forward the reply or
//! a remote error to the UI, since either can include a credential.
use std::collections::HashMap;
use std::fs::File;
use std::time::{Duration, Instant};

use zbus::blocking::{Connection, connection::Builder};
use zbus::zvariant::{Fd, OwnedValue, Value};
use zeroize::Zeroizing;

use super::{SignIn, Target, generated_password};

const PATH: &str = "/org/gnome/RemoteDesktop/Rdp/Server";
const INTERFACE: &str = "org.gnome.RemoteDesktop.Rdp.Server";

pub(super) struct Server {
    connection: Connection,
    target: Target,
}

#[derive(Default)]
pub(super) struct State {
    pub enabled: bool,
    pub port: Option<u16>,
    pub fingerprint: String,
    pub view_only: bool,
    pub cert: bool,
    pub key: bool,
}

impl State {
    pub fn listening(&self) -> bool {
        self.enabled && self.port.is_some()
    }

    fn parse(properties: &HashMap<String, OwnedValue>, settings_only: bool) -> Option<Self> {
        let text = |key| properties.get(key).and_then(|v| <&str>::try_from(v).ok()).unwrap_or("");
        Some(Self {
            enabled: bool::try_from(properties.get("Enabled")?).ok()?,
            port: u16::try_from(i32::try_from(properties.get("Port")?).ok()?)
                .ok()
                .filter(|p| *p > 0),
            fingerprint: text("TlsFingerprint").to_owned(),
            view_only: !settings_only && bool::try_from(properties.get("ViewOnly")?).ok()?,
            cert: !text("TlsCert").is_empty(),
            key: !text("TlsKey").is_empty(),
        })
    }
}

impl Server {
    pub fn connect(target: Target, interactive: bool) -> Result<Self, String> {
        let connection = match target {
            Target::Desktop => Builder::session(),
            Target::Login => Builder::system(),
        }
        .and_then(|b| {
            b.method_timeout(Duration::from_secs(if interactive { 90 } else { 3 }))
                .build()
        })
        .map_err(|_| String::from("Could not reach the GNOME desktop bus."))?;
        Ok(Self { connection, target })
    }

    fn api(&self, settings: bool) -> (&'static str, &'static str, &'static str) {
        match self.target {
            Target::Desktop => ("org.gnome.RemoteDesktop.User", PATH, INTERFACE),
            Target::Login if settings && super::split_configuration() => (
                "org.gnome.RemoteDesktop.Configuration",
                "/org/gnome/RemoteDesktop/Configuration",
                "org.gnome.RemoteDesktop.Configuration.Rdp.Server",
            ),
            Target::Login => ("org.gnome.RemoteDesktop", PATH, INTERFACE),
        }
    }

    /// With the separate configuration service the configured port need
    /// not belong to a running listener. Read it only to provision TLS.
    pub fn configuration(&self) -> Result<State, String> {
        self.properties(true)
    }

    pub fn state(&self) -> Result<State, String> {
        self.properties(false)
    }

    fn properties(&self, settings: bool) -> Result<State, String> {
        let (destination, path, interface) = self.api(settings);
        self.connection
            .call_method(
                Some(destination),
                path,
                Some("org.freedesktop.DBus.Properties"),
                "GetAll",
                &(interface,),
            )
            .ok()
            .and_then(|m| m.body().deserialize::<HashMap<String, OwnedValue>>().ok())
            .and_then(|props| State::parse(&props, interface != INTERFACE))
            .ok_or_else(|| "GNOME did not report an RDP listener. Check Remote Desktop in GNOME Settings.".into())
    }

    fn call(
        &self,
        method: &str,
        body: &(impl serde::Serialize + zbus::zvariant::DynamicType),
    ) -> Result<zbus::Message, String> {
        let (destination, path, interface) = self.api(true);
        self.connection
            .call_method(Some(destination), path, Some(interface), method, body)
            .map_err(|_| {
                String::from(match self.target {
                    Target::Desktop => {
                        "GNOME could not update desktop sharing. Check that your login keyring is unlocked."
                    }
                    Target::Login => {
                        "GNOME could not update Remote Login. Check administrator approval and GNOME Settings."
                    }
                })
            })
    }

    pub fn credentials(&self) -> Result<Option<SignIn>, String> {
        let reply = self.call("GetCredentials", &())?;
        let body = reply.body();
        let values = body
            .deserialize::<HashMap<&str, Value<'_>>>()
            .map_err(|_| String::from("GNOME returned an unreadable Windows sign-in."))?;
        Self::parse_credentials(&values)
    }

    fn parse_credentials(values: &HashMap<&str, Value<'_>>) -> Result<Option<SignIn>, String> {
        if values.is_empty() {
            return Ok(None);
        }
        let get = |key| values.get(key).and_then(|v| <&str>::try_from(v).ok());
        let (Some(user), Some(password)) = (get("username"), get("password")) else {
            return Err("Complete the Windows sign-in in GNOME Settings before continuing.".into());
        };
        // GNOME 46 returns an empty dictionary for a new profile.
        // The configuration service in GNOME 48 returns two empty fields.
        if user.is_empty() && password.is_empty() && values.len() == 2 {
            return Ok(None);
        }
        if user.is_empty() || password.is_empty() {
            return Err("Complete the Windows sign-in in GNOME Settings before continuing.".into());
        }
        Ok(Some(SignIn {
            user: user.to_owned(),
            password: Zeroizing::new(password.to_owned()),
        }))
    }

    // Reuse credentials even when they were set outside Win RDP. Only set
    // a password when GNOME reports an empty entry and the user opts in.
    pub fn ensure_sign_in(&self, user: &str, password: &str, allow_new: bool) -> Result<(), String> {
        if self.credentials()?.is_some() {
            return Ok(());
        }
        if !allow_new {
            return Err("Check the existing Remote Login sign-in in GNOME Settings before continuing.".into());
        }
        let user = if user.len() >= 2 { user } else { "desktop" };
        let generated;
        let password = if password.is_empty() {
            generated = generated_password()?;
            generated.as_str()
        } else {
            password
        };
        let values = HashMap::from([("username", Value::from(user)), ("password", Value::from(password))]);
        self.call("SetCredentials", &(values,))?;
        if !self
            .credentials()?
            .is_some_and(|saved| saved.user == user && saved.password.as_str() == password)
        {
            return Err("GNOME did not save the Windows sign-in. Unlock your login keyring and try again.".into());
        }
        Ok(())
    }

    // GNOME copies both files into its own private directory. Only file
    // descriptors travel over D-Bus. Never replace the host's identity.
    pub fn ensure_identity(&self, state: &State) -> Result<(), String> {
        if state.cert || state.key || !state.fingerprint.is_empty() {
            return if state.cert && state.key && !state.fingerprint.is_empty() {
                Ok(())
            } else {
                Err("Check the existing Remote Desktop certificate and key in GNOME Settings.".into())
            };
        }
        let identity = super::identity::Identity::new()?;
        let read = |name| File::open(identity.dir.path().join(name)).map_err(|_| "Could not read the new certificate.");
        let cert = read("rdp.crt")?;
        let key = read("rdp.key")?;
        self.call(
            "ImportCertificate",
            &(("rdp.crt", Fd::from(&cert)), ("rdp.key", Fd::from(&key))),
        )?;
        Ok(())
    }

    pub fn switch(&self, enable: bool) -> Result<State, String> {
        self.call(if enable { "Enable" } else { "Disable" }, &())?;
        if !enable && self.target == Target::Login && super::split_configuration() {
            // GNOME 48 stops the daemon itself when this call succeeds.
            if !self.configuration()?.enabled {
                return Ok(State::default());
            }
        }
        self.wait_for(enable, None)
    }

    pub fn wait_for(&self, enable: bool, occupied_port: Option<u16>) -> Result<State, String> {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let state = match self.state() {
                Ok(state) => state,
                // The separate configuration daemon starts the listener asynchronously.
                Err(_) if enable && self.target == Target::Login && super::split_configuration() => State::default(),
                Err(error) => return Err(error),
            };
            if (enable && state.listening() && state.port != occupied_port)
                || (!enable && !state.enabled && state.port.is_none())
            {
                return Ok(state);
            }
            if Instant::now() >= deadline {
                return Err(if enable {
                    "GNOME did not open an RDP port. Check the certificate, keyring and other RDP services."
                } else {
                    "GNOME did not confirm that the RDP listener stopped."
                }
                .into());
            }
            std::thread::sleep(Duration::from_millis(80));
        }
    }
}

/// GNOME can return an empty credentials dictionary for both a new
/// profile and a failed read. Check item metadata without reading any
/// password before considering a first-time write to the login keyring.
pub(super) fn desktop_sign_in_exists() -> Result<bool, String> {
    use zbus::zvariant::OwnedObjectPath;
    let server = Server::connect(Target::Desktop, false)?;
    let attributes = HashMap::from([("xdg:schema", "org.gnome.RemoteDesktop.RdpCredentials")]);
    let found = server.connection.call_method(
        Some("org.freedesktop.secrets"),
        "/org/freedesktop/secrets",
        Some("org.freedesktop.Secret.Service"),
        "SearchItems",
        &(attributes,),
    );
    let (unlocked, locked) = found
        .ok()
        .and_then(|m| {
            m.body()
                .deserialize::<(Vec<OwnedObjectPath>, Vec<OwnedObjectPath>)>()
                .ok()
        })
        .ok_or("Could not check the login keyring. Unlock it and refresh desktop sharing.")?;
    if !locked.is_empty() {
        return Err("The sharing sign-in is locked. Unlock your login keyring and refresh.".into());
    }
    if unlocked.len() > 1 {
        return Err("Check the duplicate sharing sign-ins in Passwords and Keys, then refresh.".into());
    }
    // On a freshly created login, the item lookup may succeed before
    // the daemon publishes the default collection. Never write then.
    if unlocked.is_empty() {
        let alias = server
            .connection
            .call_method(
                Some("org.freedesktop.secrets"),
                "/org/freedesktop/secrets",
                Some("org.freedesktop.Secret.Service"),
                "ReadAlias",
                &("default",),
            )
            .ok()
            .and_then(|m| m.body().deserialize::<OwnedObjectPath>().ok());
        let path = alias.filter(|p| p.as_str() != "/");
        let locked = path.and_then(|path| {
            server
                .connection
                .call_method(
                    Some("org.freedesktop.secrets"),
                    path.as_str(),
                    Some("org.freedesktop.DBus.Properties"),
                    "Get",
                    &("org.freedesktop.Secret.Collection", "Locked"),
                )
                .ok()?
                .body()
                .deserialize::<OwnedValue>()
                .ok()
                .and_then(|value| bool::try_from(value).ok())
        });
        check_collection(locked)?;
    }
    Ok(!unlocked.is_empty())
}

fn check_collection(locked: Option<bool>) -> Result<(), String> {
    match locked {
        Some(false) => Ok(()),
        Some(true) => Err("Unlock your login keyring in Passwords and Keys, then refresh.".into()),
        None => Err("The login keyring is not ready. Sign out and back in, then turn on sharing.".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_search_allows_provisioning_only_in_an_unlocked_collection() {
        assert!(check_collection(None).is_err());
        assert!(check_collection(Some(true)).is_err());
        assert!(check_collection(Some(false)).is_ok());
    }

    #[test]
    fn a_missing_sign_in_is_distinct_from_a_partial_record() {
        let pair = |name, pass| HashMap::from([("username", Value::from(name)), ("password", Value::from(pass))]);
        assert!(Server::parse_credentials(&HashMap::new()).unwrap().is_none());
        assert!(Server::parse_credentials(&pair("", "")).unwrap().is_none());
        assert!(Server::parse_credentials(&pair("user", "")).is_err());
        assert!(Server::parse_credentials(&pair("", "secret")).is_err());
        assert!(Server::parse_credentials(&HashMap::from([("username", Value::from("name"))])).is_err());
        assert!(Server::parse_credentials(&HashMap::from([("other", Value::from("value"))])).is_err());
        let complete = Server::parse_credentials(&pair("demo", "secret")).unwrap().unwrap();
        assert_eq!(complete.user, "demo");
        assert_eq!(complete.password.as_str(), "secret");
        assert!(!format!("{complete:?}").contains("secret"));
    }
}

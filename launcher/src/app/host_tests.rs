// SPDX-License-Identifier: AGPL-3.0-only
//! Host-operation ordering without running any GNOME commands. Tasks are inspected
//! and dropped: executing them would change the real desktop-sharing service.
use super::{App, Dialog, Message};
use crate::{backend::Demo, host};

fn sharing_app() -> App {
    let (mut app, _) = App::new(Box::new(Demo::default()));
    app.host.status = Some(host::Status {
        available: true,
        sharing: true,
        credentials: true,
        ..host::Status::default()
    });
    app.host.mode = Some(host::Mode::Mirror);
    app
}

fn listening_app() -> App {
    let mut app = sharing_app();
    let status = app.host.status.as_mut().unwrap();
    status.desktop = Some(host::Listener {
        port: 3390,
        fingerprint: "fixture".into(),
        view_only: true,
    });
    status.supports_login = true;
    app.dialogs.push(Dialog::Sharing);
    app
}

#[test]
fn choosing_the_vpn_changes_both_destinations_until_the_adapter_disappears() {
    let mut app = listening_app();
    let mut status = app.host.status.clone().unwrap();
    let lan = [192, 168, 1, 5].into();
    let vpn = [100, 74, 2, 7].into();
    status.addresses = vec![lan, vpn];
    status.address = Some(lan);
    status.login = Some(host::Listener {
        port: 3389,
        fingerprint: String::new(),
        view_only: false,
    });
    app.host_loaded(status.clone());
    assert_eq!(app.update(Message::HostAddress(vpn)).units(), 0);
    let _ = app.update(Message::HostAddress([198, 51, 100, 1].into()));
    app.host_loaded(status.clone());
    let active = app.host.status.as_ref().unwrap();
    assert_eq!(active.endpoint(host::Target::Login).as_deref(), Some("100.74.2.7"));
    assert_eq!(
        active.endpoint(host::Target::Desktop).as_deref(),
        Some("100.74.2.7:3390")
    );

    status.addresses = vec![lan];
    app.host_loaded(status);
    assert_eq!(app.host.selected_address, None);
    assert_eq!(app.host.status.as_ref().unwrap().address, Some(lan));
}

fn sign_in_result(id: u64) -> Message {
    Message::HostRevealed(
        id,
        host::Target::Desktop,
        Ok(host::SignIn {
            user: "fixture".into(),
            password: zeroize::Zeroizing::new("dummy-password".to_owned()),
        }),
    )
}

#[test]
fn microphone_requests_are_for_one_desktop_shortcut_and_clear_on_blur() {
    let mut app = listening_app();
    let status = app.host.status.as_mut().unwrap();
    status.address = Some([192, 168, 1, 3].into());
    status.login = Some(host::Listener {
        port: 3389,
        fingerprint: "login".into(),
        view_only: false,
    });
    assert!(status.offers_microphone(host::Target::Desktop));
    assert!(!status.offers_microphone(host::Target::Login));
    let request = || Message::HostShortcutMicrophone(true);
    assert!(!app.host.shortcut_microphone);
    let _ = app.update(request());
    assert!(app.host.shortcut_microphone);
    assert_eq!(app.update(Message::HostSaveShortcut(host::Target::Desktop)).units(), 1);
    assert!(!app.host.shortcut_microphone);

    let _ = app.update(request());
    let _ = app.update(Message::HostFocus(false));
    assert!(!app.host.shortcut_microphone);
    let _ = app.update(Message::HostFocus(true));
    let _ = app.update(request());
    let _ = app.update(Message::CloseDialog);
    assert!(!app.host.shortcut_microphone);

    app.host.status.as_mut().unwrap().supports_login = false;
    let _ = app.update(request());
    assert!(!app.host.shortcut_microphone);
}

#[test]
fn passwords_expire_hide_on_blur_and_cannot_return_after_closing() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let _guard = runtime.enter();
    let mut app = listening_app();
    let reveal = || Message::HostReveal(host::Target::Desktop);
    assert_eq!(app.update(reveal()).units(), 1);
    let first = app.host.reveal_id;
    assert_eq!(app.update(sign_in_result(first)).units(), 1);
    assert!(app.host.revealed.is_some());
    let _ = app.update(Message::HostFocus(false));
    assert!(app.host.revealed.is_none());
    assert_eq!(app.update(reveal()).units(), 0);
    let _ = app.update(Message::HostFocus(true));
    let _ = app.update(reveal());
    let second = app.host.reveal_id;
    assert_eq!(app.update(sign_in_result(second)).units(), 1);
    let _ = app.update(Message::HostHide(first));
    assert!(app.host.revealed.is_some());
    let _ = app.update(Message::HostHide(second));
    assert!(app.host.revealed.is_none());

    let _ = app.update(reveal());
    let stale = app.host.reveal_id;
    let _ = app.update(Message::CloseDialog);
    let _ = app.update(Message::OpenSharing);
    assert_eq!(app.update(sign_in_result(stale)).units(), 0);
    assert!(app.host.revealed.is_none());
    assert!(!app.host.busy);
}

#[test]
fn sharing_operations_serialize_without_changing_access_implicitly() {
    let mut app = listening_app();
    assert_eq!(app.update(Message::HostControl(false)).units(), 0);
    assert_eq!(app.update(Message::HostMode(host::Mode::Extend)).units(), 1);
    assert_eq!(app.update(Message::LoginSwitch(true)).units(), 0);
    assert_eq!(app.update(Message::HostControl(true)).units(), 0);
    assert_eq!(app.update(Message::HostSwitch(false)).units(), 0);
    let mut status = app.host.status.clone().unwrap();
    status.extend = true;
    let _ = app.update(Message::HostConfigured(Ok(status)));
    assert_eq!(app.host.mode, Some(host::Mode::Extend));
    assert!(app.host.status.as_ref().unwrap().desktop.as_ref().unwrap().view_only);
    assert_eq!(app.update(Message::HostControl(true)).units(), 1);
    assert_eq!(app.update(Message::LoginSwitch(true)).units(), 0);

    let mut app = listening_app();
    assert_eq!(app.update(Message::LoginSwitch(true)).units(), 1);
    assert_eq!(app.update(Message::HostSwitch(false)).units(), 0);
    assert_eq!(app.update(Message::HostReveal(host::Target::Desktop)).units(), 0);
    assert_eq!(app.update(Message::HostSaveShortcut(host::Target::Desktop)).units(), 0);
}

#[test]
fn an_unreadable_keyring_blocks_provisioning_but_never_prevents_disabling_access() {
    let mut app = sharing_app();
    let mut status = host::Status {
        available: true,
        sign_in_error: Some("Keyring locked".into()),
        ..host::Status::default()
    };
    app.host.pass = "dummy-password".to_owned().into();
    app.host_loaded(status.clone());
    assert!(app.host.pass.is_empty());
    assert!(!app.host.needs_credentials());
    assert_eq!(app.update(Message::HostSwitch(true)).units(), 0);
    assert_eq!(app.update(Message::HostSubmit).units(), 0);
    status.sharing = true;
    app.host_loaded(status);
    assert_eq!(app.update(Message::HostSwitch(false)).units(), 1);
}

#[test]
fn a_pending_disable_cannot_be_reversed_by_another_host_action() {
    let mut app = sharing_app();
    let disable = app.update(Message::HostSwitch(false));
    assert_eq!(disable.units(), 1);
    assert!(app.host.busy);

    // The status still says sharing is on until the pending task returns.
    assert!(app.host.status.as_ref().unwrap().sharing);
    for message in [
        Message::HostMode(host::Mode::Extend),
        Message::HostSwitch(true),
        Message::HostSwitch(false),
        Message::HostSubmit,
        Message::HostRefresh,
    ] {
        assert_eq!(app.update(message).units(), 0);
    }
    assert_eq!(app.host.mode, Some(host::Mode::Mirror));
    assert!(app.host.busy);
}

#[test]
fn a_pending_status_request_cannot_overlap_a_host_mutation() {
    let mut app = sharing_app();
    let refresh = app.update(Message::HostRefresh);
    assert_eq!(refresh.units(), 1);
    assert!(app.host.busy);
    assert_eq!(app.update(Message::HostRefresh).units(), 0);
    assert_eq!(app.update(Message::HostSwitch(false)).units(), 0);
    // Only the independent audio device scan starts. A second host check stays blocked.
    assert_eq!(app.update(Message::OpenSettings).units(), 1);
    assert!(app.audio_busy);
    assert_eq!(app.update(Message::OpenSettings).units(), 0);
}

#[test]
fn submitting_an_incomplete_sharing_form_does_not_start_hosting() {
    let mut app = sharing_app();
    app.host.status.as_mut().unwrap().sharing = false;
    app.host.status.as_mut().unwrap().credentials = false;
    app.host.pass = "dummy-password".to_owned().into();
    app.host.user = "  ".into();
    assert_eq!(app.update(Message::HostSubmit).units(), 0);
    assert!(!app.host.busy);
    assert!(!app.host.pass.is_empty());

    app.host.user = "audit-user".into();
    let enable = app.update(Message::HostSubmit);
    assert_eq!(enable.units(), 1);
    assert!(app.host.busy);
    assert!(app.host.pass.is_empty());
    assert_eq!(app.update(Message::HostSubmit).units(), 0);
}

#[test]
fn changing_mode_after_disable_completes_does_not_turn_sharing_back_on() {
    let mut app = sharing_app();
    let disable = app.update(Message::HostSwitch(false));
    assert_eq!(disable.units(), 1);
    let mut off = app.host.status.clone().unwrap();
    off.sharing = false;
    app.host_loaded(off);
    assert_eq!(app.update(Message::HostMode(host::Mode::Extend)).units(), 0);
    assert_eq!(app.host.mode, Some(host::Mode::Extend));
    assert!(!app.host.busy);
}

#[test]
fn a_port_claimed_by_remote_login_cannot_be_used_for_the_shared_desktop() {
    use host::Target::{Desktop, Login};

    let mut app = listening_app();
    let status = app.host.status.as_mut().unwrap();
    status.address = Some([192, 168, 1, 5].into());
    // The configured port can be something other than 3389.
    status.login = Some(host::Listener {
        port: 3390,
        fingerprint: "login".into(),
        view_only: false,
    });
    assert_eq!(status.endpoint(Login).as_deref(), Some("192.168.1.5:3390"));
    assert_eq!(status.endpoint(Desktop), None);
    assert!(!status.offers_microphone(Desktop));
    for action in [
        Message::HostCopyAddress(Desktop),
        Message::HostReveal(Desktop),
        Message::HostSaveShortcut(Desktop),
    ] {
        assert_eq!(app.update(action).units(), 0);
    }
    let status = app.host.status.as_mut().unwrap();
    status.desktop.as_mut().unwrap().port = 3391;
    assert_eq!(status.endpoint(Desktop).as_deref(), Some("192.168.1.5:3391"));
}

#[test]
fn remote_login_warns_about_a_stale_shortcut_only_after_a_confirmed_port_move() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let _entered = runtime.enter();
    for port in [Some(3390), Some(3392), None] {
        let mut app = listening_app();
        app.host.status.as_mut().unwrap().address = Some([192, 168, 1, 5].into());
        let mut result = app.host.status.clone().unwrap();
        assert_eq!(app.update(Message::HostCopyAddress(host::Target::Desktop)).units(), 1);
        result.login = Some(host::Listener {
            port: 3389,
            fingerprint: "login".into(),
            view_only: false,
        });
        result.desktop = port.map(|port| host::Listener {
            port,
            fingerprint: "fixture".into(),
            view_only: false,
        });
        app.host.busy = true;
        assert_eq!(app.update(Message::HostCopyAddress(host::Target::Desktop)).units(), 0);
        let _ = app.update(Message::LoginChanged(true, Ok(result)));
        assert!(!app.host.busy);
        let message = &app.toast.as_ref().unwrap().text;
        assert!(message.starts_with("Remote Login is on."));
        assert_eq!(message.contains("3392"), port == Some(3392));
        assert_eq!(message.contains("Save a new .rdp"), port == Some(3392));
        assert_eq!(message.contains("Refresh"), port.is_none());
    }
}

#[test]
fn disabling_remote_login_can_move_the_desktop_back_to_the_default_port() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let _entered = runtime.enter();
    let mut app = listening_app();
    let status = app.host.status.as_mut().unwrap();
    status.login = Some(host::Listener {
        port: 3389,
        fingerprint: "login".into(),
        view_only: false,
    });
    let mut result = status.clone();
    result.desktop.as_mut().unwrap().port = 3389;
    result.login = None;
    let _ = app.update(Message::LoginChanged(false, Ok(result)));
    let message = &app.toast.as_ref().unwrap().text;
    assert!(message.contains("Remote Login is off."));
    assert!(message.contains("3389"));
    assert!(message.contains("Save a new .rdp"));
}

#[test]
fn shutdown_needs_a_confirmed_stopped_status_before_reporting_sharing_is_off() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let _entered = runtime.enter();
    let mut app = sharing_app();
    for (status, expected) in [
        (host::Status::default(), "Could not confirm that sharing is off."),
        (app.host.status.clone().unwrap(), "Sharing is still on."),
    ] {
        let _ = app.update(Message::HostDisabled(Ok(status)));
        assert!(app.toast.as_ref().unwrap().text.starts_with(expected));
    }
}

// SPDX-License-Identifier: AGPL-3.0-only
//! Settings and desktop sharing dialogs for Quick connect.
use iced::alignment::Vertical;
use iced::mouse::Interaction;
use iced::widget::{Column, Space, button, column, container, mouse_area, pick_list, radio, row, svg, toggler};
use iced::{Fill, Padding, padding};

use crate::app::{App, Details, HOST_USER, Message, UpdateState};
use crate::audio;
use crate::host;
use crate::style::{self, ICONS, Tokens, icon};

use super::Element;
use super::widgets::{check_row, field_label, footer_button, hrule, input, label, scrollable_dialog, strong};

/// Where a row's words start, so text under a setting lines up with its title.
const INDENT: f32 = 16.0 + 18.0 + 16.0;

/// A radio choice; clicking its words chooses it as well as clicking the circle.
fn choice_row<'a, V: Copy + Eq>(
    t: Tokens,
    title: &'a str,
    detail: &'a str,
    value: V,
    selected: Option<V>,
    on: impl FnOnce(V) -> Message,
) -> Element<'a> {
    let chosen = on(value);
    let choice = row![
        radio("", value, selected, |_| chosen.clone())
            .size(16)
            .spacing(0)
            .style(style::choice(t)),
        column![label(title, 14.0, t.ink), label(detail, 12.0, t.mute)].spacing(2)
    ]
    .spacing(12)
    .padding([8, 0]);
    mouse_area(choice)
        .on_press(chosen.clone())
        .interaction(Interaction::Pointer)
        .into()
}
/// One setting: an icon, its title and a one-line description, and its control on the right.
fn setting<'a>(
    t: Tokens,
    glyph: &svg::Handle,
    title: impl iced::widget::text::IntoFragment<'a>,
    detail: Option<String>,
    control: Option<Element<'a>>,
) -> iced::widget::Row<'a, Message> {
    let mut words = column![label(title, 14.0, t.ink)].width(Fill).spacing(2);
    if let Some(detail) = detail.filter(|d| !d.is_empty()) {
        words = words.push(label(detail, 12.0, t.mute));
    }
    let mut content = row![icon(glyph, 18.0, t.ink), words]
        .spacing(16)
        .align_y(Vertical::Center);
    if let Some(control) = control {
        content = content.push(control);
    }
    content
}
/// A setting with a switch; clicking anywhere on the row toggles it too.
fn switch_setting<'a>(
    t: Tokens,
    glyph: &svg::Handle,
    title: impl iced::widget::text::IntoFragment<'a>,
    detail: Option<String>,
    on: bool,
    message: Option<fn(bool) -> Message>,
) -> Element<'a> {
    let switch = row![
        label(if on { "On" } else { "Off" }, 14.0, t.ink),
        toggler(on).size(20).style(style::switch(t)).on_toggle_maybe(message)
    ]
    .spacing(12)
    .align_y(Vertical::Center);
    let content = container(setting(t, glyph, title, detail, Some(switch.into())))
        .padding([9, 16])
        .width(Fill);
    match message {
        Some(toggle) => mouse_area(content)
            .on_press(toggle(!on))
            .interaction(Interaction::Pointer)
            .into(),
        None => content.into(),
    }
}
/// A plain setting row inside a card.
fn setting_row<'a>(
    t: Tokens,
    glyph: &svg::Handle,
    title: impl iced::widget::text::IntoFragment<'a>,
    detail: Option<String>,
    control: Option<Element<'a>>,
) -> Element<'a> {
    container(setting(t, glyph, title, detail, control))
        .padding([14, 16])
        .width(Fill)
        .into()
}
/// Content under a setting's title rather than under its icon.
fn indented<'a>(content: impl Into<Element<'a>>) -> Element<'a> {
    container(content)
        .padding(Padding {
            top: 4.0,
            right: 16.0,
            bottom: 10.0,
            left: INDENT,
        })
        .width(Fill)
        .into()
}
/// A row that folds an explanation away; the chevron shows which way it is.
fn expander<'a>(app: &App, t: Tokens, which: Details, title: &'a str, body: &'a str) -> Element<'a> {
    let open = app.details.contains(&which);
    let header = button(
        row![
            icon(&ICONS.info, 18.0, t.ink),
            label(title, 14.0, t.ink).width(Fill),
            icon(
                if open {
                    &ICONS.chevron_down
                } else {
                    &ICONS.chevron_right
                },
                16.0,
                t.mute
            ),
        ]
        .spacing(16)
        .align_y(Vertical::Center),
    )
    .width(Fill)
    .padding([14, 16])
    .style(style::quiet(t))
    .on_press(Message::ToggleDetails(which));
    let mut rows = column![header];
    if open {
        rows = rows.push(indented(label(body, 13.0, t.mute)));
    }
    rows.into()
}
/// Settings rows on one card, a hairline between them.
fn card<'a>(t: Tokens, rows: Vec<Element<'a>>) -> Element<'a> {
    let mut content = Column::new();
    for (i, r) in rows.into_iter().enumerate() {
        if i > 0 {
            content = content.push(hrule(t));
        }
        content = content.push(r);
    }
    container(content)
        .width(Fill)
        .style(style::card(t, style::SURFACE))
        .clip(true)
        .into()
}
fn group_title<'a>(t: Tokens, title: &'a str) -> Element<'a> {
    container(strong(title, 14.0, t.ink))
        .padding(padding::top(18).bottom(4))
        .into()
}
fn caption<'a>(t: Tokens, words: impl iced::widget::text::IntoFragment<'a>) -> Element<'a> {
    container(label(words, 12.0, t.mute)).padding([2, 4]).into()
}

/// Share the destination separately from the password. These controls are
/// available only after GNOME reports an actual listening port.
fn windows_access(app: &App, t: Tokens, target: host::Target) -> Element<'_> {
    let panel = &app.host;
    let status = panel.status.as_ref();
    let endpoint = status.and_then(|s| s.endpoint(target));
    let sign_in = panel.revealed.as_ref().filter(|(which, _)| *which == target);
    let offer_microphone = status.is_some_and(|s| s.offers_microphone(target));
    let action = |title: &'static str, message: Message, available: bool| {
        button(label(title, 13.0, t.ink))
            .padding([6, 10])
            .style(style::plain(t))
            .on_press_maybe((available && !panel.busy).then_some(message))
    };
    let mut content = Column::new().spacing(8);
    if panel.busy {
        // Enabling Remote Login can move desktop sharing to a different
        // port while GNOME is asking for approval.
        content = content.push(label("Checking the address…", 13.0, t.mute));
    } else if let Some(address) = &endpoint {
        content = content.push(strong(address.clone(), 16.0, t.ink));
    } else {
        content = content.push(label("Check your LAN or VPN address and refresh.", 13.0, t.mute));
    }
    let actions = row![
        action("Copy address", Message::HostCopyAddress(target), endpoint.is_some()),
        action("Save .rdp", Message::HostSaveShortcut(target), endpoint.is_some()),
        action(
            if sign_in.is_some() {
                "Hide sign-in"
            } else {
                "Show sign-in"
            },
            Message::HostReveal(target),
            true
        )
    ]
    .spacing(6)
    .wrap();
    content = content.push(actions);
    if offer_microphone && !panel.busy {
        content = content.push(check_row(
            t,
            "Request a microphone in the next .rdp file",
            panel.shortcut_microphone,
            Message::HostShortcutMicrophone,
        ));
    }
    if let Some((_, value)) = sign_in {
        content = content
            .push(label("Windows username", 12.0, t.mute))
            .push(label(value.user.as_str(), 14.0, t.ink))
            .push(label("Password (hidden again in 30 seconds)", 12.0, t.mute))
            .push(label(value.password.as_str(), 15.0, t.ink));
        if let Some(listener) = status
            .and_then(|s| s.listener(target))
            .filter(|l| !l.fingerprint.is_empty())
        {
            let heading = if status.is_some_and(|s| s.supports_login) {
                "Certificate fingerprint (SHA-256)"
            } else {
                "Configured certificate fingerprint (SHA-256)"
            };
            content = content
                .push(label(heading, 12.0, t.mute))
                .push(label(listener.fingerprint.as_str(), 12.0, t.ink).wrapping(iced::widget::text::Wrapping::Glyph));
        }
    }
    indented(content)
}

fn sharing<'a>(app: &'a App, t: Tokens) -> Vec<Element<'a>> {
    let host = &app.host;
    let status = host.status.clone().unwrap_or_default();
    let summary = match &host.status {
        None => "Checking GNOME Remote Desktop\u{2026}",
        _ if host.busy => "Checking with GNOME\u{2026}",
        Some(s) if !s.available => "Install GNOME Remote Desktop and sign in to a GNOME or Zorin desktop.",
        Some(s) if s.sharing && s.mirror_only && s.extend => {
            "Disconnecting a virtual screen can sign you out of Zorin 18. Save your work and switch to mirroring before connecting."
        }
        Some(s) if s.listener(host::Target::Desktop).is_some_and(|l| l.view_only) => {
            "Windows can view this desktop while it is unlocked. Remote control is off."
        }
        Some(s) if s.listener(host::Target::Desktop).is_some() => {
            "Open the .rdp file on Windows. This desktop must be unlocked."
        }
        Some(s) if s.sharing && !s.supports_login => {
            "Sharing is enabled. Check the connection details in GNOME Settings."
        }
        Some(s) if s.sharing => {
            "Enabled, but GNOME has not confirmed a listening port. Unlock this desktop and refresh."
        }
        Some(s) if s.headless => "Stop the separate headless session before sharing your current desktop.",
        Some(host::Status {
            sign_in_error: Some(error),
            ..
        }) => error.as_str(),
        Some(s) if s.credentials => {
            "Windows can connect while this desktop is unlocked. Your existing sign-in and permissions will be used."
        }
        Some(_) => {
            "Let Windows control this desktop while it is unlocked. Turn on sharing to generate a Windows password."
        }
    };
    let mut rows = vec![switch_setting(
        t,
        &ICONS.share,
        "Share this desktop",
        Some(summary.into()),
        status.sharing,
        (!host.busy && ((status.available && status.sharing) || status.can_enable())).then_some(Message::HostSwitch),
    )];
    if !host.busy
        && status.addresses.len() > 1
        && (status.listener(host::Target::Desktop).is_some() || status.login.is_some())
    {
        let address = pick_list(status.addresses.clone(), status.address, Message::HostAddress)
            .placeholder("Select address")
            .width(168)
            .text_size(13)
            .padding([6, 10])
            .style(style::pick(t))
            .menu_style(style::pick_menu(t));
        rows.push(setting_row(
            t,
            &ICONS.monitor,
            "LAN or VPN address",
            Some("Choose the network Windows can reach. This changes the address shown and saved here.".into()),
            Some(address.into()),
        ));
    }
    if let Some(desktop) = status.listener(host::Target::Desktop) {
        rows.push(windows_access(app, t, host::Target::Desktop));
        rows.push(switch_setting(
            t,
            &ICONS.monitor,
            "Allow remote control",
            Some("Let viewers use your keyboard and mouse.".into()),
            !desktop.view_only,
            (!host.busy && !status.headless).then_some(Message::HostControl),
        ));
    }
    if status.available && !status.headless && !host.busy && (status.sharing || status.can_enable()) {
        let mut inner = Column::new().spacing(2);
        if status.mirror_only && status.sharing && status.extend {
            inner = inner.push(
                button(strong("Switch to mirroring", 13.0, t.accent_ink))
                    .style(style::primary(t))
                    .padding([8, 14])
                    .on_press(Message::HostMode(host::Mode::Mirror)),
            );
        } else if !status.mirror_only {
            inner = inner
                .push(choice_row(
                    t,
                    "Show my screen",
                    "Windows sees the same screen as you.",
                    host::Mode::Mirror,
                    host.mode,
                    Message::HostMode,
                ))
                .push(choice_row(
                    t,
                    "Virtual screen",
                    "Use a separate screen in this session.",
                    host::Mode::Extend,
                    host.mode,
                    Message::HostMode,
                ));
        }
        if host.needs_credentials() {
            inner = inner.push(
                row![
                    field_label(
                        t,
                        "Sharing name",
                        input(t, "", &host.user, Message::HostUser).id(HOST_USER)
                    ),
                    field_label(
                        t,
                        "Sharing password",
                        input(t, "Automatic", host.pass.as_str(), |v| Message::HostPass(v.into()))
                            .secure(true)
                            .on_submit(Message::HostSubmit)
                    ),
                    button(strong("Turn on", 13.0, t.accent_ink))
                        .padding([8, 14])
                        .style(style::primary(t))
                        .on_press_maybe((!host.user.trim().is_empty()).then_some(Message::HostSubmit)),
                ]
                .spacing(8)
                .align_y(Vertical::Bottom)
                .padding(padding::top(6)),
            );
        }
        if !status.mirror_only || (status.sharing && status.extend) || host.needs_credentials() {
            rows.push(indented(inner));
        }
    }
    if status.supports_login {
        let on = status.login.is_some();
        rows.push(switch_setting(
            t,
            &ICONS.share,
            "Remote Login",
            Some(if on {
                "Use after boot or when locked. Sign in to Linux after Remote Login. This can end an existing session."
            } else {
                "Reach the sign-in screen after a restart, lock or sign-out. Requires administrator approval. Enabling this can disconnect viewers and change the sharing port. Signing in remotely can end an existing session."
            }.into()),
            on,
            (!host.busy).then_some(Message::LoginSwitch),
        ));
        if on {
            rows.push(windows_access(app, t, host::Target::Login));
        }
    }
    let open = button(
        row![label("Open", 13.0, t.ink), icon(&ICONS.external, 14.0, t.ink)]
            .spacing(8)
            .align_y(Vertical::Center),
    )
    .padding([6, 12])
    .style(style::plain(t))
    .on_press(Message::HostOpenSettings);
    let refresh = button(
        row![icon(&ICONS.refresh, 14.0, t.ink), label("Refresh", 13.0, t.ink)]
            .spacing(8)
            .align_y(Vertical::Center),
    )
    .padding([6, 12])
    .style(style::plain(t))
    .on_press_maybe((!host.busy).then_some(Message::HostRefresh));
    rows.push(setting_row(
        t,
        &ICONS.gear,
        "GNOME Remote Desktop settings",
        None,
        Some(row![refresh, open].spacing(8).into()),
    ));
    rows.push(expander(
        app,
        t,
        Details::Sharing,
        "About sharing",
        "Use a trusted LAN or VPN. Keep the computer awake. GNOME runs the service even when Win RDP is closed. \
         When Remote Login uses port 3389, sharing can move to another port. Refresh and save a new shortcut if the address changes. \
         Shortcuts contain the address and any microphone request you selected. Windows controls device access and may ask you to verify the certificate the first time.",
    ));
    rows
}

fn updates(app: &App, t: Tokens) -> Element<'_> {
    let updates = &app.updates;
    let installed = matches!(updates.state, UpdateState::Installed);
    let busy = matches!(updates.state, UpdateState::Checking | UpdateState::Installing);
    let control = if installed {
        footer_button(t, "Restart", true, app.sessions.is_empty().then_some(Message::Restart))
    } else {
        footer_button(t, "Check for updates", false, (!busy).then_some(Message::CheckUpdates))
    };
    let mut rows = vec![setting_row(
        t,
        &ICONS.refresh,
        format!("Win RDP {}", app.version),
        Some(updates.status()),
        Some(control),
    )];
    if let Some(version) = updates.available().filter(|_| !installed) {
        let reason = if !crate::updater::packaged() {
            Some("Use the official amd64 Debian package for in-app installation.")
        } else if !app.sessions.is_empty() {
            Some("Close open desktops before installing.")
        } else {
            None
        };
        let mut actions = row![].spacing(8).align_y(Vertical::Center);
        if updates.show_notice() {
            actions = actions.push(
                button(label("Dismiss", 13, t.accent))
                    .style(style::link(t))
                    .on_press(Message::DismissUpdate),
            );
        }
        if reason.is_none() {
            actions = actions.push(footer_button(
                t,
                "Install…",
                true,
                (!busy).then_some(Message::InstallUpdate),
            ));
        }
        rows.push(setting_row(
            t,
            &ICONS.up,
            format!("Win RDP {version}"),
            reason.map(String::from),
            Some(actions.into()),
        ));
    }
    rows.push(switch_setting(
        t,
        &ICONS.gear,
        "Check automatically",
        Some("Once a day when Win RDP opens.".into()),
        !updates.manual_only,
        Some(Message::AutomaticUpdates),
    ));
    card(t, rows)
}

fn audio_card(app: &App, t: Tokens) -> Element<'_> {
    let settings = &app.library.preferences.audio;
    let devices = &app.audio_devices;
    let width = 192;
    let picker = |(options, selected), message: fn(Option<String>) -> Message| {
        pick_list(options, Some(selected), move |choice: audio::Choice| message(choice.id))
            .width(width)
            .text_size(13)
            .padding([6, 10])
            .style(style::pick(t))
            .menu_style(style::pick_menu(t))
            .into()
    };
    let buffer = pick_list(audio::Buffer::ALL, Some(settings.buffer), Message::AudioBuffer)
        .width(width)
        .text_size(13)
        .padding([6, 10])
        .style(style::pick(t))
        .menu_style(style::pick_menu(t));
    let refresh = button(
        row![
            icon(&ICONS.refresh, 15.0, t.ink),
            label(
                if app.audio_busy {
                    "Checking…"
                } else {
                    "Refresh devices"
                },
                13.0,
                t.ink
            )
        ]
        .spacing(8)
        .align_y(Vertical::Center),
    )
    .padding([6, 10])
    .style(style::quiet(t))
    .on_press_maybe((!app.audio_busy).then_some(Message::RefreshAudio));
    card(
        t,
        vec![
            setting_row(
                t,
                &ICONS.speaker,
                "Speakers",
                None,
                Some(picker(
                    audio::choices(&devices.outputs, settings.output.as_deref()),
                    Message::AudioOutput,
                )),
            ),
            setting_row(
                t,
                &ICONS.microphone,
                "Microphone",
                None,
                Some(picker(
                    audio::choices(&devices.inputs, settings.input.as_deref()),
                    Message::AudioInput,
                )),
            ),
            setting_row(
                t,
                &ICONS.waveform,
                "Playback buffer",
                Some("Increase it if sound cuts out.".into()),
                Some(buffer.into()),
            ),
            container(row![Space::new().width(Fill), refresh])
                .padding([5, 8])
                .into(),
        ],
    )
}

/// The settings themselves, the same in the page and the dialog.
fn body(app: &App, t: Tokens) -> Column<'_, Message> {
    let mut connecting = vec![setting_row(
        t,
        &ICONS.network,
        "UDP when the computer allows it",
        Some("Otherwise the desktop opens over TCP, by itself.".into()),
        None,
    )];
    connecting.push(expander(
        app,
        t,
        Details::Protocol,
        "Protocol details",
        "Desktops open over reliable RDP-UDP using MS-RDPEUDP version 1 or 2 or MS-RDPEUDP2, \
         shown beside the computer as UDP v1, v2 and v3.",
    ));
    column![
        group_title(t, "Appearance"),
        card(
            t,
            vec![switch_setting(
                t,
                &ICONS.palette,
                "Dark appearance",
                None,
                app.library.preferences.dark,
                Some(Message::SetDark),
            ),],
        ),
        group_title(t, "Software updates"),
        updates(app, t),
        group_title(t, "Connecting to Windows"),
        card(t, connecting),
        caption(
            t,
            "Turn on speakers, microphone or printer sharing in Edit for each computer."
        ),
        group_title(t, "Session audio"),
        audio_card(app, t),
        caption(
            t,
            "These devices apply to new sessions. Choosing a microphone keeps your sharing permissions unchanged."
        ),
        group_title(t, "Sharing this computer"),
        card(t, sharing(app, t)),
        container(
            row![
                svg(ICONS.logo.clone()).width(16).height(16),
                label(
                    format!("Win RDP {} \u{b7} powered by the IronRDP engine", app.version),
                    12.0,
                    t.mute
                ),
            ]
            .spacing(10)
            .align_y(Vertical::Center)
        )
        .padding(padding::top(20).left(4)),
    ]
    .spacing(4)
}

pub(super) fn sharing_dialog(app: &App, t: Tokens) -> Element<'_> {
    dialog(t, "Share this PC", column![card(t, sharing(app, t))])
}

pub(super) fn view(app: &App, t: Tokens) -> Element<'_> {
    if matches!(app.updates.state, UpdateState::Installing) {
        return container(
            column![
                strong("Installing Win RDP", 16, t.ink),
                label(
                    "Approve the system prompt and wait for installation to finish.",
                    13,
                    t.mute
                ),
            ]
            .spacing(10),
        )
        .max_width(400)
        .padding(22)
        .style(style::card(t, style::SURFACE))
        .into();
    }
    dialog(t, "Settings", body(app, t))
}

fn dialog<'a>(t: Tokens, title: &'static str, body: Column<'a, Message>) -> Element<'a> {
    let content = body.padding(Padding {
        top: 0.0,
        right: 22.0,
        bottom: 18.0,
        left: 22.0,
    });
    let footer = row![
        Space::new().width(Fill),
        footer_button(t, "Close", false, Some(Message::CloseDialog))
    ];
    scrollable_dialog(t, 560.0, title, content, footer.into())
}

#[cfg(test)]
mod tests {
    use iced::{Event, Point, Settings, Size, keyboard, mouse};
    use iced_test::Simulator;
    use ironrdp_rdpsnd_native::AudioDeviceInfo;

    use super::*;
    use crate::backend::Demo;

    #[test]
    fn the_three_audio_pickers_are_independent_at_compact_and_wide_sizes() {
        for width in [380.0, 500.0] {
            let (mut app, _) = App::new(Box::new(Demo::default()));
            let endpoint = |id: &str| AudioDeviceInfo {
                id: id.into(),
                name: id.into(),
                is_default: false,
            };
            let _ = app.update(Message::AudioDevices(audio::Devices {
                inputs: vec![endpoint("alsa:input")],
                outputs: vec![endpoint("alsa:output")],
            }));
            let mut ui = Simulator::with_size(
                Settings {
                    default_font: style::ui_font(),
                    default_text_size: 13.into(),
                    ..Settings::default()
                },
                Size::new(width, 450.0),
                audio_card(&app, app.tokens()),
            );
            // Ctrl+wheel selects the next item under the pointer in an iced pick list.
            for title in ["Speakers", "Microphone", "Playback buffer"] {
                let row = ui.find(title).expect("setting visible").bounds();
                ui.point_at(Point::new(width - 80.0, row.center_y() + 4.0));
                let _ = ui.simulate([
                    Event::Keyboard(keyboard::Event::ModifiersChanged(keyboard::Modifiers::COMMAND)),
                    Event::Mouse(mouse::Event::WheelScrolled {
                        delta: mouse::ScrollDelta::Lines { x: 0.0, y: -1.0 },
                    }),
                ]);
            }
            let messages: Vec<_> = ui.into_messages().collect();
            assert_eq!(messages.len(), 3);
            for message in messages {
                let _ = app.update(message);
            }
            let preferences = &app.library.preferences.audio;
            assert_eq!(preferences.output.as_deref(), Some("alsa:output"));
            assert_eq!(preferences.input.as_deref(), Some("alsa:input"));
            assert_eq!(preferences.buffer, audio::Buffer::Balanced);
        }
    }
}

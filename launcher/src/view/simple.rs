// SPDX-License-Identifier: AGPL-3.0-only
//! Quick connect and the shared launcher frame.
use iced::alignment::Vertical;
use iced::widget::{Space, button, column, container, keyed_column, mouse_area, pick_list, row, svg, text_input};
use iced::{Fill, Length, padding};

use crate::app::{App, COMPUTER_BOX, ConnectionOption, MAIN_SCROLL, Message, Page, SessionState};
use crate::library::Profile;
use crate::style::{self, ICONS, Tokens, icon};

use super::widgets::{
    caption_button, check_row, computer_row, footer_button, hrule, label, line, resolution_picker, scroll, strong,
};
use super::{Element, browse};

pub(super) fn view(app: &App, t: Tokens) -> Element<'_> {
    let update = app.updates.show_notice().then(|| {
        let text = if matches!(app.updates.state, crate::app::UpdateState::Installed) {
            "Restart to update"
        } else {
            "Update available"
        };
        container(
            button(label(text, 12, t.accent))
                .style(style::link(t))
                .on_press(Message::OpenSettings),
        )
        .height(Fill)
        .align_y(Vertical::Center)
    });
    let caption = row![
        mouse_area(
            container(
                row![
                    svg(ICONS.logo.clone()).width(18).height(18),
                    label("Win RDP", 12, t.ink)
                ]
                .spacing(10)
                .align_y(Vertical::Center)
            )
            .padding(padding::left(14))
            .width(Fill)
            .height(Fill)
            .align_y(Vertical::Center)
        )
        .on_press(Message::Drag),
        update,
        caption_button(
            t,
            if t.dark { &ICONS.sun } else { &ICONS.moon },
            Message::SetDark(!t.dark),
            false
        ),
        caption_button(t, &ICONS.gear, Message::OpenSettings, false),
        caption_button(t, &ICONS.minimize, Message::Minimize, false),
        caption_button(t, &ICONS.close, Message::CloseRequested, true),
    ]
    .height(36);
    let (body, footer) = if app.page == Page::Quick {
        quick(app, t)
    } else {
        browse::view(app, t)
    };
    column![
        caption,
        container(body).height(Fill).width(Fill).style(style::layer_plain(t)),
        hrule(t),
        container(footer).width(Fill).padding([14, 21])
    ]
    .into()
}

fn quick(app: &App, t: Tokens) -> (Element<'_>, Element<'_>) {
    let banner = container(
        row![
            svg(ICONS.remote.clone()).width(76).height(56),
            column![
                strong("Remote Desktop Connection", 20, t.ink),
                label("Connect to a Windows computer", 13, t.mute)
            ]
            .spacing(3)
        ]
        .spacing(15)
        .align_y(Vertical::Center),
    )
    .padding([19, 23])
    .width(Fill)
    .style(style::header(t));
    let placeholder = "Computer name or IP address";
    let field = text_input(placeholder, &app.computer_box)
        .id(COMPUTER_BOX)
        .on_input(Message::BoxInput)
        .on_paste(Message::BoxPaste)
        .on_submit(Message::ConnectChosen);
    let field = super::widgets::launcher_field(t, &app.computer_box, placeholder, 14, field, !app.dialogs.is_empty());
    let value = app.computer_box.trim();
    let selected = app.simple_match();
    let account: Element<'_> = if let Some(p) = selected {
        row![
            label("User name", 12, t.mute),
            line(
                if p.username.is_empty() {
                    "Ask when connecting"
                } else {
                    &p.username
                },
                12.,
                t.ink,
                Fill
            ),
            button(label("Change", 12, t.accent))
                .padding(0)
                .style(style::link(t))
                .on_press(Message::EditChosen)
        ]
        .spacing(10)
        .align_y(Vertical::Center)
        .into()
    } else if crate::endpoint::parse(value).is_ok() {
        line(
            format!("New computer at {value}. Enter asks for the account."),
            12.,
            t.mute,
            Fill,
        )
    } else {
        label("Pick a computer, or type an address.", 12, t.mute).into()
    };
    let form = column![
        row![
            label("Computer", 13, t.ink).width(Fill),
            button(
                row![icon(&ICONS.share, 16.0, t.accent), label("Share this PC", 13, t.accent)]
                    .spacing(6)
                    .align_y(Vertical::Center)
            )
            .padding(0)
            .style(style::link(t))
            .on_press(Message::OpenSharing),
        ]
        .align_y(Vertical::Center),
        Space::new().height(6),
        field,
        container(account).height(41).align_y(Vertical::Center),
        hrule(t)
    ]
    .padding(padding::horizontal(25).top(5));
    let panel = if app.options_open {
        options(app, t)
    } else {
        recent(app, t)
    };
    let body = column![banner, form, panel];
    let disclosure = button(
        row![
            icon(
                if app.options_open {
                    &ICONS.up
                } else {
                    &ICONS.chevron_down
                },
                15.,
                t.ink
            ),
            label(
                if app.options_open {
                    "Hide options"
                } else {
                    "Show options"
                },
                13,
                t.ink
            )
        ]
        .spacing(7)
        .align_y(Vertical::Center),
    )
    .padding([7, 2])
    .style(style::quiet(t))
    .on_press(Message::OptionsToggle);
    let connect = if let Some(session) = selected.and_then(|p| app.live_for(&p.id)) {
        footer_button(t, "Disconnect", false, Some(Message::Disconnect(session.id.clone())))
    } else {
        footer_button(
            t,
            "Connect",
            true,
            app.can_connect_simple().then_some(Message::ConnectChosen),
        )
    };
    let footer = row![
        disclosure,
        Space::new().width(Fill),
        footer_button(t, "Browse", false, Some(Message::ShowPage(Page::Computers))),
        connect
    ]
    .spacing(8)
    .align_y(Vertical::Center);
    (body.into(), footer.into())
}

fn recent(app: &App, t: Tokens) -> Element<'_> {
    let items = app.recent();
    let heading = if !app.quick_query.is_empty() {
        "Matching computers"
    } else {
        "Recent computers"
    };
    let list: Element<'_> = if items.is_empty() {
        column![
            label(
                if !app.quick_query.is_empty() {
                    "No saved computers match."
                } else {
                    "No saved computers yet."
                },
                13,
                t.mute
            ),
            button(label("Add PC", 13, t.accent))
                .style(style::link(t))
                .on_press(Message::NewFromBox)
        ]
        .spacing(6)
        .align_x(iced::Alignment::Center)
        .into()
    } else {
        scroll(
            t,
            keyed_column(
                items
                    .into_iter()
                    .map(|p| (uuid::Uuid::parse_str(&p.id).unwrap_or_default(), recent_row(app, t, p))),
            )
            .spacing(2),
        )
        .id(MAIN_SCROLL)
        .height(Fill)
        .into()
    };
    column![
        container(label(heading, 12, t.mute)).padding(padding::left(8).top(10).bottom(6)),
        container(list).center(Fill)
    ]
    .padding(padding::horizontal(17).bottom(12))
    .into()
}

fn recent_row<'a>(app: &'a App, t: Tokens, p: &'a Profile) -> Element<'a> {
    let mut content = row![
        svg(ICONS.monitor.clone()).width(18).height(18),
        line(p.name.as_str(), 13., t.ink, Fill)
    ]
    .spacing(10)
    .align_y(Vertical::Center);
    if let Some(s) = app.live_for(&p.id) {
        content = content
            .push(container(Space::new().width(7).height(7)).style(style::fill(t.live, 4.)))
            .push(label(
                if s.state == SessionState::Connecting {
                    "Connecting"
                } else {
                    "Connected"
                },
                11.5,
                t.live,
            ))
            .push(label(s.label(), 11.5, t.mute));
    }
    let address = container(line(p.address.as_str(), 12., t.mute, Length::Shrink))
        .max_width(175)
        .clip(true);
    computer_row(
        t,
        &p.id,
        app.chosen.as_ref() == Some(&p.id),
        content.push(address).padding([9, 11]),
        Message::Activate(p.id.clone()),
    )
}

fn options(app: &App, t: Tokens) -> Element<'_> {
    let o = app.options;
    let display = pick_list(
        ["Windowed", "Full screen"],
        Some(if o.fullscreen { "Full screen" } else { "Windowed" }),
        |v| Message::SetConnectionOption(ConnectionOption::Fullscreen, v == "Full screen"),
    )
    .width(170)
    .text_size(13)
    .padding([5, 10])
    .style(style::pick(t))
    .menu_style(style::pick_menu(t));
    let toggle = |title, on, which| {
        check_row(t, title, on, move |enabled| {
            Message::SetConnectionOption(which, enabled)
        })
    };
    let panel = column![
        row![
            label("Connection options", 12, t.mute),
            Space::new().width(Fill),
            button(label("Reset", 12, t.accent))
                .padding(0)
                .style(style::link(t))
                .on_press(Message::ResetOptions)
        ],
        row![label("Display", 13, t.ink), Space::new().width(Fill), display].align_y(Vertical::Center),
        resolution_picker(t, o.resolution, Message::SetResolution),
        row![
            container(toggle("Share the clipboard", o.clipboard, ConnectionOption::Clipboard)).width(Fill),
            container(toggle("Play remote audio here", o.audio, ConnectionOption::Audio)).width(Fill)
        ],
        row![
            container(toggle("Microphone", o.microphone, ConnectionOption::Microphone)).width(Fill),
            container(toggle("Printer", o.printer, ConnectionOption::Printer)).width(Fill)
        ],
    ]
    .extend(
        super::widgets::audio_devices_label(o)
            .map(|label| toggle(label, o.multiple_audio_devices, ConnectionOption::MultipleAudioDevices)),
    )
    .spacing(11)
    .padding(padding::vertical(12).left(25));
    // Leave room between the scrollbar and the window's resize border.
    container(scroll(t, panel).height(Fill))
        .padding(padding::right(13))
        .into()
}

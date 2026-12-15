// SPDX-License-Identifier: AGPL-3.0-only
//! Pick a saved computer, manage favourites, or disconnect an open desktop.
use iced::alignment::Vertical;
use iced::widget::{Space, button, column, container, keyed_column, row, svg, text_input};
use iced::{Fill, color, padding};

use crate::app::{App, FILTER, MAIN_SCROLL, Message, Page, Session, relative_date};
use crate::library::Profile;
use crate::style::{self, ICONS, Tokens, icon};

use super::widgets::{computer_row, footer_button, label, line, scroll, strong};
use super::{Element, now_ms};

pub(super) fn view(app: &App, t: Tokens) -> (Element<'_>, Element<'_>) {
    let heading = row![
        strong("Saved computers", 19, t.ink),
        Space::new().width(Fill),
        button(
            row![icon(&ICONS.plus, 15., t.ink), label("Add PC", 13, t.ink)]
                .spacing(6)
                .align_y(Vertical::Center)
        )
        .padding([6, 12])
        .style(style::plain(t))
        .on_press(Message::NewComputer)
    ]
    .align_y(Vertical::Center);
    let placeholder = "Find a computer";
    let search = text_input(placeholder, &app.filter)
        .id(FILTER)
        .on_input(Message::FilterInput)
        .on_paste(Message::FilterPaste)
        .on_submit(Message::FilterSubmit);
    let search = super::widgets::launcher_field(t, &app.filter, placeholder, 13, search, !app.dialogs.is_empty());
    let tab = |name, page| {
        let active = app.page == page;
        button(
            column![
                label(name, 13, t.ink),
                container(Space::new().width(20).height(3)).style(style::fill(
                    if active { t.accent } else { iced::Color::TRANSPARENT },
                    2.
                ))
            ]
            .align_x(iced::Alignment::Center)
            .spacing(5),
        )
        .padding([3, 8])
        .style(style::quiet(t))
        .on_press(Message::ShowPage(page))
    };
    let tabs = row![
        tab("All PCs", Page::Computers),
        tab("Favourites", Page::Favourites),
        tab("Connected", Page::Open)
    ]
    .spacing(10);
    let mut rows = Vec::new();
    if app.page == Page::Open {
        let query = app.filter.trim().to_lowercase();
        for session in &app.sessions {
            if session.name.to_lowercase().contains(&query) || session.address().to_lowercase().contains(&query) {
                rows.push((
                    uuid::Uuid::parse_str(&session.id).unwrap_or_default(),
                    session_row(t, session),
                ));
            }
        }
    } else {
        for p in app.library_rows() {
            rows.push((uuid::Uuid::parse_str(&p.id).unwrap_or_default(), saved_row(app, t, p)));
        }
    }
    let list: Element<'_> = if rows.is_empty() {
        let message = match app.page {
            _ if !app.filter.trim().is_empty() => "No computers found",
            Page::Favourites => "No favourites yet",
            Page::Open => "Nothing open right now",
            _ => "No saved computers yet",
        };
        container(label(message, 13, t.mute)).center(Fill).into()
    } else {
        scroll(t, keyed_column(rows).spacing(2))
            .id(MAIN_SCROLL)
            .height(Fill)
            .into()
    };
    let body = column![heading, search, tabs, list]
        .spacing(11)
        .padding(padding::horizontal(22).vertical(16));
    let mut footer = row![
        Space::new().width(Fill),
        footer_button(t, "Back", false, Some(Message::ShowPage(Page::Quick)))
    ]
    .spacing(8);
    if app.page != Page::Open {
        footer = footer.push(footer_button(
            t,
            "Select",
            true,
            app.pending.as_ref().map(|_| Message::SelectComputer),
        ));
    }
    (body.into(), footer.into())
}

fn session_row<'a>(t: Tokens, s: &'a Session) -> Element<'a> {
    row![
        svg(ICONS.monitor.clone()).width(18).height(18),
        column![
            line(s.name.as_str(), 13., t.ink, Fill),
            line(s.address(), 12., t.mute, Fill)
        ]
        .width(Fill),
        label(if s.label().is_empty() { "Connecting" } else { s.label() }, 12, t.live),
        button(label("Disconnect", 13, t.danger))
            .padding([6, 10])
            .style(style::plain(t))
            .on_press(Message::Disconnect(s.id.clone()))
    ]
    .align_y(Vertical::Center)
    .spacing(10)
    .padding([6, 8])
    .into()
}

fn saved_row<'a>(app: &'a App, t: Tokens, p: &'a Profile) -> Element<'a> {
    let selected = app.pending.as_ref() == Some(&p.id);
    let mut content = row![
        svg(ICONS.monitor.clone()).width(18).height(18),
        column![
            line(p.name.as_str(), 13., t.ink, Fill),
            line(p.address.as_str(), 12., t.mute, Fill)
        ]
        .width(Fill)
    ]
    .spacing(10)
    .align_y(Vertical::Center);
    if let Some(s) = app.live_for(&p.id) {
        content = content.push(label(
            if s.label().is_empty() { "Connecting" } else { s.label() },
            12,
            t.live,
        ));
    } else if !p.last_connected.is_empty() {
        content = content.push(label(
            format!("Last opened {}", relative_date(&p.last_connected, now_ms())),
            11.5,
            t.mute,
        ));
    }
    let choose = computer_row(
        t,
        &p.id,
        selected,
        content.padding([6, 10]),
        Message::RowPressed(p.id.clone()),
    );
    let favourite = if p.favorite {
        icon(&ICONS.star_filled, 16., color!(0xEBA400))
    } else {
        icon(&ICONS.star, 16., t.mute)
    };
    row![
        choose,
        button(favourite)
            .padding(7)
            .style(style::quiet(t))
            .on_press(Message::ToggleFavourite(p.id.clone())),
        button(label("Edit", 13, t.accent))
            .padding([6, 9])
            .style(style::quiet(t))
            .on_press(Message::Edit(p.id.clone()))
    ]
    .align_y(Vertical::Center)
    .spacing(3)
    .into()
}

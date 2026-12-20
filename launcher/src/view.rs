// SPDX-License-Identifier: AGPL-3.0-only
//! Composes the launcher window, dialog layers and notifications.
mod browse;
mod dialogs;
mod settings;
mod simple;
mod widgets;

use iced::alignment::{Horizontal, Vertical};
use iced::widget::{Space, button, column, container, mouse_area, opaque, row, stack};
use iced::{Color, Fill, Padding};

use crate::app::{App, Dialog, Message};
use crate::style;

use widgets::label;

type Element<'a> = iced::Element<'a, Message>;

pub fn view(app: &App) -> Element<'_> {
    let t = app.tokens();
    let base = simple::view(app, t);
    let mut layers: Vec<Element<'_>> = vec![
        container(base)
            .width(Fill)
            .height(Fill)
            .style(style::background(t))
            .into(),
    ];
    for dialog in &app.dialogs {
        let body = match dialog {
            Dialog::Computer(form) => dialogs::computer(t, form),
            Dialog::Password(form) => dialogs::password(t, form),
            Dialog::Confirm(confirm) => dialogs::confirm(t, confirm),
            Dialog::Sharing => settings::sharing_dialog(app, t),
            Dialog::Settings => settings::view(app, t),
        };
        layers.push(opaque(container(body).center(Fill).padding(12).style(style::backdrop)));
    }
    if let Some(toast) = &app.toast {
        let dismiss = button(label("Dismiss", 13.0, t.base))
            .padding([4, 10])
            .on_press(Message::DismissToast)
            .style(move |_, s| button::Style {
                background: matches!(s, button::Status::Hovered).then(|| Color { a: 0.12, ..t.base }.into()),
                text_color: t.base,
                border: iced::Border {
                    color: Color { a: 0.2, ..t.base },
                    width: 1.0,
                    radius: 6.0.into(),
                },
                ..button::Style::default()
            });
        // The text takes what the button leaves, so a long message wraps instead of pushing Dismiss out.
        let card = container(
            row![label(toast.text.as_str(), 13.0, t.base).width(Fill), dismiss]
                .spacing(12)
                .align_y(Vertical::Center),
        )
        .padding(Padding {
            top: 10.0,
            right: 12.0,
            bottom: 10.0,
            left: 16.0,
        })
        .max_width(560)
        .style(style::toast(t));
        layers.push(
            container(card)
                .width(Fill)
                .height(Fill)
                .align_x(Horizontal::Center)
                .align_y(Vertical::Bottom)
                // The simple window's Connect sits in a footer at the bottom; the notice stays above it.
                .padding(Padding {
                    bottom: 68.0,
                    ..Padding::new(16.0)
                })
                .into(),
        );
    }
    if undecorated() {
        layers.push(resize_border());
    }
    stack(layers).width(Fill).height(Fill).into()
}

/// Give the custom frame native resize drags without moving the controls inward.
fn resize_border() -> Element<'static> {
    use iced::Length::Fixed;
    use iced::mouse::Interaction::{
        ResizingDiagonallyDown, ResizingDiagonallyUp, ResizingHorizontally, ResizingVertically,
    };
    use iced::window::Direction::{East, North, NorthEast, NorthWest, South, SouthEast, SouthWest, West};

    let edge = Fixed(5.0);
    let corner = Fixed(12.0);
    let handle = |direction, cursor, width, height| {
        mouse_area(Space::new().width(width).height(height))
            .interaction(cursor)
            .on_press(Message::DragResize(direction))
    };
    column![
        row![
            handle(NorthWest, ResizingDiagonallyDown, corner, corner),
            handle(North, ResizingVertically, Fill, edge),
            handle(NorthEast, ResizingDiagonallyUp, corner, corner)
        ],
        row![
            handle(West, ResizingHorizontally, edge, Fill),
            Space::new().width(Fill),
            handle(East, ResizingHorizontally, edge, Fill)
        ]
        .height(Fill),
        row![
            handle(SouthWest, ResizingDiagonallyUp, corner, corner),
            handle(South, ResizingVertically, Fill, edge),
            handle(SouthEast, ResizingDiagonallyDown, corner, corner)
        ]
        .align_y(Vertical::Bottom),
    ]
    .into()
}

/// Use the launcher caption alone unless WINRDP_SYSTEM_FRAME is set.
pub fn undecorated() -> bool {
    std::env::var_os("WINRDP_SYSTEM_FRAME").is_none()
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

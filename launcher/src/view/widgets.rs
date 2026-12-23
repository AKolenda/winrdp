// SPDX-License-Identifier: AGPL-3.0-only
//! Shared controls, typography and dialog framing for the launcher.
use iced::alignment::{Horizontal, Vertical};
use iced::widget::text::Wrapping;
use iced::widget::{
    Column, Space, button, checkbox, column, container, hover, pick_list, row, scrollable, svg, text, text_input,
};
use iced::{Color, Fill, Length, Padding};

use crate::app::{ConnectionOption, ConnectionOptions, Message};
use crate::library::RESOLUTIONS;
use crate::style::{self, Tokens, bold, icon};

use super::Element;

pub(super) fn label<'a>(
    content: impl text::IntoFragment<'a>,
    size: impl Into<iced::Pixels>,
    color: Color,
) -> text::Text<'a> {
    text(content).size(size).color(color)
}
pub(super) fn strong<'a>(
    content: impl text::IntoFragment<'a>,
    size: impl Into<iced::Pixels>,
    color: Color,
) -> text::Text<'a> {
    label(content, size, color).font(bold())
}
/// One line that never wraps; overflow is cut at the column edge.
pub(super) fn line<'a>(
    content: impl text::IntoFragment<'a>,
    size: f32,
    color: Color,
    width: impl Into<Length>,
) -> Element<'a> {
    container(label(content, size, color).wrapping(Wrapping::None))
        .width(width)
        .clip(true)
        .into()
}
/// Vertical scrolling with a thin scroller beside the content rather than over it.
pub(super) fn scroll<'a>(t: Tokens, content: impl Into<Element<'a>>) -> scrollable::Scrollable<'a, Message> {
    scrollable(content)
        .direction(scrollable::Direction::Vertical(
            scrollable::Scrollbar::new().width(6).scroller_width(6).margin(2),
        ))
        .spacing(2)
        .style(style::scrollbar(t))
}
pub(super) fn hrule<'a>(t: Tokens) -> Element<'a> {
    container(Space::new())
        .width(Fill)
        .height(1)
        .style(style::rule(t))
        .into()
}
/// A button that swaps in a second rendering while hovered, so its icon can change colour too.
pub(super) fn caption_button<'a>(t: Tokens, handle: &svg::Handle, message: Message, close: bool) -> Element<'a> {
    let make = |tint: Color| {
        button(container(icon(handle, 16.0, tint)).center(Fill))
            .width(44)
            .height(Fill)
            .padding(0)
            .style(style::caption(t, close))
            .on_press(message.clone())
    };
    hover(make(t.mute), make(if close { Color::WHITE } else { t.ink }))
}
pub(super) fn check_row<'a>(
    t: Tokens,
    text_label: &'a str,
    checked: bool,
    on_toggle: impl Fn(bool) -> Message + 'a,
) -> Element<'a> {
    checkbox(checked)
        .label(text_label)
        .on_toggle(on_toggle)
        .size(16)
        .spacing(9)
        .text_size(13)
        .style(style::check(t))
        .into()
}

pub(super) fn audio_devices_label(options: ConnectionOptions) -> Option<&'static str> {
    match (options.audio, options.microphone) {
        (true, true) => Some("Let Windows use any speaker or microphone"),
        (false, true) => Some("Let Windows use any microphone"),
        (true, false) => Some("Let Windows use any speaker"),
        (false, false) => None,
    }
}

/// The computer editor lists a full description of each option.
pub(super) fn connection_options<'a>(
    tokens: Tokens,
    options: ConnectionOptions,
    on_change: fn(ConnectionOption, bool) -> Message,
) -> impl Iterator<Item = Element<'a>> {
    [
        ("Open full screen", ConnectionOption::Fullscreen, options.fullscreen),
        ("Share the clipboard", ConnectionOption::Clipboard, options.clipboard),
        ("Play remote audio here", ConnectionOption::Audio, options.audio),
        (
            "Send my microphone to the remote computer",
            ConnectionOption::Microphone,
            options.microphone,
        ),
        (
            audio_devices_label(options).unwrap_or_default(),
            ConnectionOption::MultipleAudioDevices,
            options.multiple_audio_devices,
        ),
        (
            "Offer my printer to the remote computer",
            ConnectionOption::Printer,
            options.printer,
        ),
    ]
    .into_iter()
    .filter(|(label, _, _)| !label.is_empty())
    .map(move |(label, option, enabled)| check_row(tokens, label, enabled, move |value| on_change(option, value)))
}
/// One entry of the resolution list: a fixed desktop size, or `None` to follow the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ResolutionChoice(Option<(u16, u16)>);
impl std::fmt::Display for ResolutionChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0 {
            None => f.write_str("Match the window"),
            Some((width, height)) => write!(f, "{width} \u{d7} {height}"),
        }
    }
}
/// The Resolution choice beside the connection options.
pub(super) fn resolution_picker<'a>(
    t: Tokens,
    current: Option<(u16, u16)>,
    on_pick: fn(Option<(u16, u16)>) -> Message,
) -> Element<'a> {
    let choices: Vec<ResolutionChoice> = std::iter::once(ResolutionChoice(None))
        .chain(RESOLUTIONS.iter().map(|size| ResolutionChoice(Some(*size))))
        .collect();
    row![
        label("Resolution", 13.0, t.ink),
        Space::new().width(Fill),
        pick_list(
            choices,
            Some(ResolutionChoice(current)),
            move |choice: ResolutionChoice| on_pick(choice.0)
        )
        .text_size(13)
        .padding([5, 10])
        .width(170)
        .style(style::pick(t))
        .menu_style(style::pick_menu(t)),
    ]
    .align_y(Vertical::Center)
    .into()
}
pub(super) fn input<'a>(
    t: Tokens,
    placeholder: &str,
    value: &str,
    on_input: impl Fn(String) -> Message + 'a,
) -> text_input::TextInput<'a, Message> {
    text_input(placeholder, value)
        .on_input(on_input)
        .padding([8, 10])
        .size(13)
        .style(style::field(t))
}
/// A disabled iced text input still participates in Tab traversal. While a dialog
/// is open, paint the field as text so it cannot receive keyboard events or focus.
pub(super) fn launcher_field<'a>(
    t: Tokens,
    value: &'a str,
    placeholder: &'a str,
    size: u16,
    input: text_input::TextInput<'a, Message>,
    covered: bool,
) -> Element<'a> {
    if covered {
        let (text, ink) = if value.is_empty() {
            (placeholder, t.mute)
        } else {
            (value, t.ink)
        };
        container(line(text, f32::from(size), ink, Fill))
            .padding([8, 10])
            .style(style::card(t, style::CONTROL))
            .into()
    } else {
        input
            .size(f32::from(size))
            .padding([8, 10])
            .style(style::field(t))
            .into()
    }
}

pub(super) fn field_label<'a>(t: Tokens, caption: &'a str, field: impl Into<Element<'a>>) -> Element<'a> {
    column![label(caption, 12.0, t.mute), field.into()].spacing(5).into()
}

/// Cap the whole dialog so its footer stays visible as the body shrinks.
pub(super) fn scrollable_dialog<'a>(
    t: Tokens,
    width: f32,
    title: &'a str,
    body: impl Into<Element<'a>>,
    footer: Element<'a>,
) -> Element<'a> {
    let body = scroll(t, body).height(Fill);
    container(dialog_frame(t, width, Some(title), body.into(), footer))
        .center_x(Fill)
        .max_height(492)
        .into()
}

pub(super) fn dialog_frame<'a>(
    t: Tokens,
    width: f32,
    heading: Option<&'a str>,
    body: Element<'a>,
    footer: Element<'a>,
) -> Element<'a> {
    let mut content = Column::new();
    if let Some(title) = heading {
        content = content.push(
            row![
                strong(title, 15.0, t.ink).width(Fill),
                button(container(label("\u{00D7}", 18.0, t.mute)).center(Fill))
                    .width(30)
                    .height(30)
                    .padding(0)
                    .style(style::quiet_mute(t))
                    .on_press(Message::CloseDialog)
            ]
            .align_y(Vertical::Center)
            .padding(Padding {
                top: 16.0,
                right: 16.0,
                bottom: 0.0,
                left: 22.0,
            }),
        );
    }
    content = content.push(body).push(hrule(t)).push(
        container(footer)
            .width(Fill)
            .padding([12, 22])
            .style(style::dialog_footer(t)),
    );
    container(content).max_width(width).style(style::dialog(t)).into()
}
/// A single mouse area handles both clicks so the first press reaches iced's double-click detector.
pub(super) fn computer_row<'a>(
    t: Tokens,
    id: &str,
    selected: bool,
    content: impl Into<Element<'a>>,
    activate: Message,
) -> Element<'a> {
    let background = if selected { t.selected } else { t.layer };
    let row = container(content)
        .width(Fill)
        .style(style::fill(background, style::CONTROL));
    let highlight =
        container(Space::new().width(Fill).height(Fill)).style(style::fill(Color { a: 0.05, ..t.ink }, style::CONTROL));
    iced::widget::mouse_area(hover(row, highlight))
        .on_press(Message::Choose(id.to_owned()))
        .on_double_click(activate)
        .interaction(iced::mouse::Interaction::Pointer)
        .into()
}

pub(super) fn footer_button<'a>(t: Tokens, caption: &'a str, primary: bool, message: Option<Message>) -> Element<'a> {
    let ink = if message.is_none() {
        t.mute
    } else if primary {
        t.accent_ink
    } else {
        t.ink
    };
    let text = if primary {
        strong(caption, 13.0, ink)
    } else {
        label(caption, 13.0, ink)
    };
    // At least 96 px wide, like the Windows dialog buttons, and wider when the label needs it.
    button(column![Space::new().width(64), text].align_x(Horizontal::Center))
        .padding([7, 16])
        .style(move |theme, status| {
            if primary {
                style::primary(t)(theme, status)
            } else {
                style::plain(t)(theme, status)
            }
        })
        .on_press_maybe(message)
        .into()
}

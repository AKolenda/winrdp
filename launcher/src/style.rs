// SPDX-License-Identifier: AGPL-3.0-only
//! The launcher's look: one token set for light and dark, in the Windows 11 manner.
use std::sync::{LazyLock, OnceLock};

use iced::overlay::menu;
use iced::widget::{button, checkbox, container, pick_list, radio, scrollable, svg, text_input, toggler};
use iced::{Background, Border, Color, Font, Shadow, Theme, border, color, font};

#[derive(Clone, Copy, Debug)]
pub struct Tokens {
    /// The window behind everything: title bar and navigation.
    pub base: Color,
    /// The body of the launcher.
    pub layer: Color,
    /// Cards, rows and dialogs on the layer.
    pub panel: Color,
    pub ink: Color,
    pub mute: Color,
    pub line: Color,
    pub hover: Color,
    pub selected: Color,
    pub accent: Color,
    pub accent_ink: Color,
    pub live: Color,
    pub danger: Color,
    pub field: Color,
    pub field_line: Color,
    pub dark: bool,
}
pub const LIGHT: Tokens = Tokens {
    base: color!(0xF3F3F3),
    layer: color!(0xFFFFFF),
    panel: color!(0xFFFFFF),
    ink: color!(0x1A1A1A),
    mute: color!(0x5F5F5F),
    line: color!(0xE5E5E5),
    hover: color!(0xEAEAEA),
    selected: color!(0xCDE8FF),
    accent: color!(0x0067C0),
    accent_ink: color!(0xFFFFFF),
    live: color!(0x0F7B0F),
    danger: color!(0xC42B1C),
    field: color!(0xFFFFFF),
    field_line: color!(0x8A8A8A),
    dark: false,
};
pub const DARK: Tokens = Tokens {
    base: color!(0x202020),
    layer: color!(0x1C1C1C),
    panel: color!(0x2D2D2D),
    ink: color!(0xFFFFFF),
    mute: color!(0xC5C5C5),
    line: color!(0x3A3A3A),
    hover: color!(0x353535),
    selected: color!(0x17496C),
    accent: color!(0x60CDFF),
    accent_ink: color!(0x000000),
    live: color!(0x6CCB5F),
    danger: color!(0xFF99A4),
    field: color!(0x2B2B2B),
    field_line: color!(0x9A9A9A),
    dark: true,
};
/// Control corners (buttons, fields, navigation items).
pub const CONTROL: f32 = 4.0;
/// Surface corners (cards, dialogs, the content pane).
pub const SURFACE: f32 = 8.0;
impl Tokens {
    pub fn theme(self) -> Theme {
        Theme::custom(
            if self.dark { "Win RDP dark" } else { "Win RDP" },
            iced::theme::Palette {
                background: self.base,
                text: self.ink,
                primary: self.accent,
                success: self.live,
                warning: color!(0xB7791F),
                danger: self.danger,
            },
        )
    }
}

/// The desktop's interface font (GNOME's `font-name`, else fontconfig's sans-serif),
/// the way the webview's `system-ui` resolved it.
pub fn ui_font() -> Font {
    static FONT: OnceLock<Font> = OnceLock::new();
    *FONT.get_or_init(|| {
        system_font_family().map_or(Font::DEFAULT, |name| Font::with_name(Box::leak(name.into_boxed_str())))
    })
}
fn system_font_family() -> Option<String> {
    let run = |program: &str, args: &[&str]| {
        std::process::Command::new(program)
            .args(args)
            .stderr(std::process::Stdio::null())
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
    };
    // 'Inter 10' -> Inter; the trailing number is the size.
    let gnome = run("gsettings", &["get", "org.gnome.desktop.interface", "font-name"]).map(|s| {
        let s = s.trim_matches('\'');
        s.rsplit_once(' ')
            .filter(|(_, size)| size.parse::<f32>().is_ok())
            .map_or(s, |(name, _)| name)
            .to_owned()
    });
    gnome
        .filter(|s| !s.is_empty())
        .or_else(|| run("fc-match", &["-f", "%{family[0]}", "sans-serif"]).filter(|s| !s.is_empty()))
}
pub fn bold() -> Font {
    Font {
        weight: font::Weight::Semibold,
        ..ui_font()
    }
}

// ---------- icons ----------
const STAR: &str =
    r#"<path d="m8 1.9 1.85 3.85 4.2.55-3.07 2.92.78 4.17L8 11.37l-3.76 2.02.78-4.17L1.95 6.3l4.2-.55z"/>"#;
fn stroke_icon(view_box: u32, body: &str) -> svg::Handle {
    svg::Handle::from_memory(format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {view_box} {view_box}" fill="none" stroke="#000" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round">{body}</svg>"##
    ).into_bytes())
}
pub struct Icons {
    pub logo: svg::Handle,
    pub remote: svg::Handle,
    pub moon: svg::Handle,
    pub sun: svg::Handle,
    pub up: svg::Handle,
    pub gear: svg::Handle,
    pub minimize: svg::Handle,
    pub close: svg::Handle,
    pub chevron_down: svg::Handle,
    pub chevron_right: svg::Handle,
    pub monitor: svg::Handle,
    pub star: svg::Handle,
    pub star_filled: svg::Handle,
    pub external: svg::Handle,
    pub speaker: svg::Handle,
    pub waveform: svg::Handle,
    pub microphone: svg::Handle,
    pub refresh: svg::Handle,
    pub palette: svg::Handle,
    pub share: svg::Handle,
    pub network: svg::Handle,
    pub info: svg::Handle,
    pub plus: svg::Handle,
}
pub static ICONS: LazyLock<Icons> = LazyLock::new(|| {
    Icons {
    logo: svg::Handle::from_memory(include_bytes!("../assets/winrdp.svg").as_slice()),
    remote: svg::Handle::from_memory(include_bytes!("../assets/remote.svg").as_slice()),
    monitor: svg::Handle::from_memory(include_bytes!("../assets/monitor.svg").as_slice()),
    moon: stroke_icon(20, r#"<path d="M16.9 12.5A7.6 7.6 0 0 1 7.5 3.1a7.4 7.4 0 1 0 9.4 9.4Z"/>"#),
    up: stroke_icon(16,r#"<path d="m4 10 4-4 4 4"/>"#),
    sun: stroke_icon(16, r#"<circle cx="8" cy="8" r="2.2"/><path d="M8 1.8v1.6M8 12.6v1.6M1.8 8h1.6M12.6 8h1.6M3.6 3.6l1.1 1.1M11.3 11.3l1.1 1.1M3.6 12.4l1.1-1.1M11.3 4.7l1.1-1.1"/>"#),
    gear: stroke_icon(24,r#"<path d="M10 2h4l.6 3 2 .9 2.6-1.3 2.2 3.5-2.1 2v3.5l2.1 2-2.2 3.5-2.6-1.2-2 .9L14 22h-4l-.6-3.2-2-.9-2.6 1.2-2.2-3.5 2.1-2v-3.5l-2.1-2 2.2-3.5L7.4 6l2-1z"/><circle cx="12" cy="12" r="3.5"/>"#),
    minimize: stroke_icon(16, r#"<path d="M3 8h10"/>"#),
    close: stroke_icon(16, r#"<path d="m4 4 8 8m0-8-8 8"/>"#),
    chevron_down: stroke_icon(16, r#"<path d="m4 6 4 4 4-4"/>"#),
    chevron_right: stroke_icon(16, r#"<path d="m6 4 4 4-4 4"/>"#),
    star: stroke_icon(16, STAR),
    star_filled: svg::Handle::from_memory(format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="#000" stroke="#000" stroke-width="1.45" stroke-linejoin="round">{STAR}</svg>"##
    ).into_bytes()),
    external: stroke_icon(16, r#"<path d="M9.5 2.5h4v4M13.5 2.5 7.5 8.5M12 9.5v3a1 1 0 0 1-1 1H3.5a1 1 0 0 1-1-1V5a1 1 0 0 1 1-1h3"/>"#),
    speaker: stroke_icon(16, r#"<path d="M1.5 6h3L8 3v10l-3.5-3h-3zM10.5 5.5a4 4 0 0 1 0 5M12.5 3a7 7 0 0 1 0 10"/>"#),
    waveform: stroke_icon(16, r#"<path d="M2 7v2M5 4v8M8 1.8v12.4M11 5v6M14 7v2"/>"#),
    microphone: stroke_icon(16, r#"<rect x="5.6" y="1.5" width="4.8" height="8" rx="2.4"/><path d="M3 7a5 5 0 0 0 10 0M8 12v2.5m-2.5 0h5"/>"#),
    refresh: stroke_icon(16, r#"<path d="M13 8a5 5 0 1 1-1.5-3.6M13 2.5v3h-3"/>"#),
    palette: stroke_icon(16, r#"<path d="M8 1.8a6.2 6.2 0 1 0 0 12.4c1 0 1.4-.6 1.4-1.3 0-1-.9-1.2-.9-2s.6-1.3 1.5-1.3h1.6a2.6 2.6 0 0 0 2.6-2.6C14.2 4.3 11.4 1.8 8 1.8z"/><circle cx="5" cy="7" r=".6"/><circle cx="7.2" cy="4.6" r=".6"/><circle cx="10.3" cy="5" r=".6"/>"#),
    share: stroke_icon(16, r#"<rect x="1.6" y="2.6" width="12.8" height="9" rx="1.4"/><path d="M6 13.7h4M8 9.4V5m-2 2 2-2 2 2"/>"#),
    network: stroke_icon(16, r#"<circle cx="8" cy="8" r="6.2"/><path d="M1.8 8h12.4M8 1.8c1.8 1.7 2.6 3.8 2.6 6.2S9.8 12.5 8 14.2C6.2 12.5 5.4 10.4 5.4 8S6.2 3.5 8 1.8z"/>"#),
    info: stroke_icon(16, r#"<circle cx="8" cy="8" r="6.2"/><path d="M8 7.2v4M8 4.9v.1"/>"#),
    plus: stroke_icon(16, r#"<path d="M8 3v10M3 8h10"/>"#),
}
});
/// A monochrome icon drawn in `tint`.
pub fn icon<'a>(handle: &svg::Handle, size: f32, tint: Color) -> svg::Svg<'a> {
    svg(handle.clone())
        .width(size)
        .height(size)
        .style(move |_, _| svg::Style { color: Some(tint) })
}

// ---------- shared shapes ----------
fn radius(r: f32) -> border::Radius {
    r.into()
}
fn outline(color: Color, width: f32, r: f32) -> Border {
    Border {
        color,
        width,
        radius: radius(r),
    }
}
/// The edge of a surface above the page (dialogs, the dropdown). No blurred shadow: with the
/// tiny-skia renderer a blur paints over its own surface and outside the repainted region.
fn raised_line(t: Tokens) -> Color {
    if t.dark { color!(0x454545) } else { color!(0xC8C8C8) }
}
fn faded(c: Color) -> Color {
    Color { a: c.a * 0.45, ..c }
}
fn darker(c: Color) -> Color {
    Color {
        r: c.r * 0.94,
        g: c.g * 0.94,
        b: c.b * 0.94,
        a: c.a,
    }
}

// ---------- buttons ----------
fn button_base(
    status: button::Status,
    background: Option<Color>,
    hover: Option<Color>,
    text: Color,
    line: Color,
) -> button::Style {
    let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
    let fill = if hovered { hover.or(background) } else { background };
    let style = button::Style {
        background: fill.map(Background::Color),
        text_color: text,
        border: outline(line, if line.a > 0.0 { 1.0 } else { 0.0 }, CONTROL),
        shadow: Shadow::default(),
        snap: true,
    };
    if status == button::Status::Disabled {
        return button::Style {
            background: style.background.map(|b| match b {
                Background::Color(c) => Background::Color(faded(c)),
                other => other,
            }),
            text_color: faded(text),
            border: Border {
                color: faded(line),
                ..style.border
            },
            ..style
        };
    }
    style
}
/// The ordinary bordered button.
pub fn plain(t: Tokens) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, s| button_base(s, Some(t.panel), Some(t.hover), t.ink, t.line)
}
pub fn primary(t: Tokens) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, s| {
        // Disabled, an accent button turns neutral rather than a washed-out accent.
        if s == button::Status::Disabled {
            return button::Style {
                background: Some(t.line.into()),
                text_color: Color { a: 0.7, ..t.mute },
                border: outline(Color::TRANSPARENT, 0.0, CONTROL),
                shadow: Shadow::default(),
                snap: true,
            };
        }
        button_base(
            s,
            Some(t.accent),
            Some(darker(t.accent)),
            t.accent_ink,
            Color::TRANSPARENT,
        )
    }
}
/// Borderless until hovered.
pub fn quiet(t: Tokens) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, s| button_base(s, None, Some(t.hover), t.ink, Color::TRANSPARENT)
}
pub fn quiet_mute(t: Tokens) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, s| {
        let ink = if matches!(s, button::Status::Hovered | button::Status::Pressed) {
            t.ink
        } else {
            t.mute
        };
        button_base(s, None, Some(t.hover), ink, Color::TRANSPARENT)
    }
}
pub fn danger_text(t: Tokens) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, s| button_base(s, None, Some(t.hover), t.danger, Color::TRANSPARENT)
}
pub fn link(t: Tokens) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, s| {
        let style = button_base(s, None, None, t.accent, Color::TRANSPARENT);
        button::Style {
            border: Border::default(),
            ..style
        }
    }
}
/// Minimize and close in the caption; close turns red.
pub fn caption(t: Tokens, close: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, s| {
        let hovered = matches!(s, button::Status::Hovered | button::Status::Pressed);
        let (fill, ink) = match (hovered, close) {
            (true, true) => (Some(color!(0xC42B1C)), Color::WHITE),
            (true, false) => (Some(t.hover), t.ink),
            _ => (None, t.mute),
        };
        button::Style {
            background: fill.map(Background::Color),
            text_color: ink,
            border: Border::default(),
            shadow: Shadow::default(),
            snap: true,
        }
    }
}
// ---------- containers ----------
pub fn background(t: Tokens) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(t.base.into()),
        text_color: Some(t.ink),
        ..container::Style::default()
    }
}
pub fn card(t: Tokens, r: f32) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(t.panel.into()),
        border: outline(t.line, 1.0, r),
        ..container::Style::default()
    }
}
pub fn header(t: Tokens) -> impl Fn(&Theme) -> container::Style {
    move |_| {
        let tint = if t.dark { color!(0x202D3D) } else { color!(0xEEF6FF) };
        let gradient = iced::gradient::Linear::new(iced::Degrees(165.0))
            .add_stop(0.0, tint)
            .add_stop(0.95, t.layer);
        container::Style {
            background: Some(gradient.into()),
            ..Default::default()
        }
    }
}
/// The simple window's content: the lighter layer, edge to edge.
pub fn layer_plain(t: Tokens) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(t.layer.into()),
        text_color: Some(t.ink),
        ..container::Style::default()
    }
}
pub fn dialog(t: Tokens) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(t.panel.into()),
        text_color: Some(t.ink),
        border: outline(raised_line(t), 1.0, SURFACE),
        shadow: Shadow::default(),
        snap: true,
    }
}
pub fn dialog_footer(t: Tokens) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(t.base.into()),
        border: Border {
            color: t.line,
            width: 0.0,
            radius: border::Radius::default().bottom(8.0),
        },
        ..container::Style::default()
    }
}
pub fn backdrop(_: &Theme) -> container::Style {
    container::Style {
        background: Some(Color::from_rgba8(0, 0, 0, 0.4).into()),
        ..container::Style::default()
    }
}
pub fn toast(t: Tokens) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(t.ink.into()),
        text_color: Some(t.base),
        border: outline(Color::TRANSPARENT, 0.0, 8.0),
        shadow: Shadow::default(),
        snap: true,
    }
}
pub fn fill(c: Color, r: f32) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(c.into()),
        border: outline(Color::TRANSPARENT, 0.0, r),
        ..container::Style::default()
    }
}
/// The one-pixel line between rows and panels.
pub fn rule(t: Tokens) -> impl Fn(&Theme) -> container::Style {
    fill(t.line, 0.0)
}
/// Keep the thumb visible against both themes, with stronger contrast on hover.
pub fn scrollbar(t: Tokens) -> impl Fn(&Theme, scrollable::Status) -> scrollable::Style {
    move |_, s| {
        let active = matches!(s, scrollable::Status::Dragged { .. })
            || matches!(
                s,
                scrollable::Status::Hovered {
                    is_vertical_scrollbar_hovered: true,
                    ..
                }
            );
        let rail = scrollable::Rail {
            background: None,
            border: Border::default(),
            scroller: scrollable::Scroller {
                background: (if active { t.mute } else { t.field_line }).into(),
                border: outline(Color::TRANSPARENT, 0.0, 3.0),
            },
        };
        scrollable::Style {
            container: container::Style::default(),
            vertical_rail: rail,
            horizontal_rail: rail,
            gap: None,
            auto_scroll: scrollable::AutoScroll {
                background: t.panel.into(),
                border: outline(t.line, 1.0, 99.0),
                shadow: Shadow::default(),
                icon: t.mute,
            },
        }
    }
}

// ---------- inputs ----------
pub fn field(t: Tokens) -> impl Fn(&Theme, text_input::Status) -> text_input::Style {
    move |_, s| text_input::Style {
        background: t.field.into(),
        border: outline(
            if matches!(s, text_input::Status::Focused { .. }) {
                t.accent
            } else {
                raised_line(t)
            },
            1.0,
            CONTROL,
        ),
        icon: t.mute,
        placeholder: t.mute,
        value: t.ink,
        selection: Color { a: 0.35, ..t.accent },
    }
}
/// A drop-down list drawn like a text field.
pub fn pick(t: Tokens) -> impl Fn(&Theme, pick_list::Status) -> pick_list::Style {
    move |_, s| pick_list::Style {
        text_color: t.ink,
        placeholder_color: t.mute,
        handle_color: t.mute,
        background: t.field.into(),
        border: outline(
            if matches!(s, pick_list::Status::Opened { .. }) {
                t.accent
            } else {
                t.line
            },
            1.0,
            CONTROL,
        ),
    }
}
/// The open list of a [`pick`] drop-down.
pub fn pick_menu(t: Tokens) -> impl Fn(&Theme) -> menu::Style {
    move |_| menu::Style {
        background: t.panel.into(),
        border: outline(t.line, 1.0, CONTROL),
        text_color: t.ink,
        selected_text_color: t.ink,
        selected_background: t.selected.into(),
        shadow: Shadow::default(),
    }
}
pub fn check(t: Tokens) -> impl Fn(&Theme, checkbox::Status) -> checkbox::Style {
    move |_, s| {
        let (checked, hovered) = match s {
            checkbox::Status::Active { is_checked } => (is_checked, false),
            checkbox::Status::Hovered { is_checked } => (is_checked, true),
            checkbox::Status::Disabled { is_checked } => (is_checked, false),
        };
        let fill = if checked {
            if hovered { darker(t.accent) } else { t.accent }
        } else if hovered {
            t.hover
        } else {
            t.field
        };
        checkbox::Style {
            background: fill.into(),
            icon_color: t.accent_ink,
            border: outline(if checked { Color::TRANSPARENT } else { t.field_line }, 1.0, 3.0),
            text_color: Some(t.ink),
        }
    }
}
pub fn choice(t: Tokens) -> impl Fn(&Theme, radio::Status) -> radio::Style {
    move |_, s| {
        let selected = match s {
            radio::Status::Active { is_selected } | radio::Status::Hovered { is_selected } => is_selected,
        };
        radio::Style {
            background: t.field.into(),
            dot_color: t.accent,
            border_width: 1.0,
            border_color: if selected { t.accent } else { t.field_line },
            text_color: Some(t.ink),
        }
    }
}
pub fn switch(t: Tokens) -> impl Fn(&Theme, toggler::Status) -> toggler::Style {
    move |_, s| {
        let on = match s {
            toggler::Status::Active { is_toggled }
            | toggler::Status::Hovered { is_toggled }
            | toggler::Status::Disabled { is_toggled } => is_toggled,
        };
        let disabled = matches!(s, toggler::Status::Disabled { .. });
        let style = toggler::Style {
            background: (if on { t.accent } else { t.field }).into(),
            background_border_width: if on { 0.0 } else { 1.0 },
            background_border_color: t.field_line,
            foreground: (if on { t.accent_ink } else { t.mute }).into(),
            foreground_border_width: 0.0,
            foreground_border_color: Color::TRANSPARENT,
            text_color: Some(t.ink),
            border_radius: None,
            padding_ratio: 0.2,
        };
        if disabled {
            toggler::Style {
                background: Color {
                    a: 0.45,
                    ..if on { t.accent } else { t.field }
                }
                .into(),
                ..style
            }
        } else {
            style
        }
    }
}

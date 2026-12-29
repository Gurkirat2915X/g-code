//! Deep-space cosmic violet & Stealth Plum theme tokens and reusable `iced` primitives.

use iced::font::{Family, Weight};
use iced::widget::{button, container, scrollable, text, Space};
use iced::{Background, Border, Color, Element, Font, Length, Theme};

#[derive(Clone, Copy)]
pub struct GTheme {
    pub bg_void: Color,
    pub surface: Color,
    pub surface_alt: Color,
    pub accent: Color,
    pub accent_soft: Color,
    pub success: Color,
    pub warning: Color,
    pub error: Color,
    pub text: Color,
    pub text_dim: Color,
    pub muted: Color,
    pub badge_fg: Color,
    pub diff_add_bg: Color,
    pub diff_del_bg: Color,
    pub nebula_a: Color,
    pub nebula_b: Color,
    pub nebula_c: Color,
}

pub const fn rgb(r: u8, g: u8, b: u8) -> Color {
    Color::from_rgb(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0)
}

pub const fn rgba(r: u8, g: u8, b: u8, a: f32) -> Color {
    Color::from_rgba(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, a)
}

pub const THEME_COSMIC: GTheme = GTheme {
    bg_void: rgb(8, 10, 20),
    surface: rgb(14, 17, 32),
    surface_alt: rgb(20, 24, 46),
    accent: rgb(187, 154, 247),      // #bb9af7 cosmic violet
    accent_soft: rgb(125, 207, 255), // #7dcfff electric star cyan
    success: rgb(115, 218, 202),     // #73daca aurora teal
    warning: rgb(224, 175, 104),     // #e0af68 warm solar gold
    error: rgb(247, 118, 142),       // #f7768e nebula rose
    text: rgb(224, 230, 252),        // crisp starlight
    text_dim: rgb(174, 184, 222),    // readable dusk slate
    muted: rgb(116, 128, 174),       // higher-contrast muted metadata
    badge_fg: rgb(11, 13, 24),       // void obsidian
    diff_add_bg: rgba(115, 218, 202, 0.12),
    diff_del_bg: rgba(247, 118, 142, 0.12),
    nebula_a: rgb(58, 34, 98),
    nebula_b: rgb(24, 56, 92),
    nebula_c: rgb(72, 28, 66),
};

pub const THEME_SECRET: GTheme = GTheme {
    bg_void: rgb(18, 14, 26),
    surface: rgb(36, 27, 47),
    surface_alt: rgb(46, 35, 62),
    accent: rgb(203, 166, 247),
    accent_soft: rgb(245, 194, 231),
    success: rgb(148, 226, 213),
    warning: rgb(249, 226, 175),
    error: rgb(243, 139, 168),
    text: rgb(214, 222, 248),
    text_dim: rgb(178, 184, 212),
    muted: rgb(134, 138, 166),
    badge_fg: rgb(24, 24, 37),
    diff_add_bg: rgba(148, 226, 213, 0.12),
    diff_del_bg: rgba(243, 139, 168, 0.12),
    nebula_a: rgb(68, 36, 86),
    nebula_b: rgb(46, 28, 64),
    nebula_c: rgb(88, 38, 68),
};

pub const MONO: Font = Font {
    family: Family::Name("Consolas"),
    weight: Weight::Normal,
    stretch: iced::font::Stretch::Normal,
    style: iced::font::Style::Normal,
};
pub const MONO_BOLD: Font = Font {
    family: Family::Name("Consolas"),
    weight: Weight::Bold,
    stretch: iced::font::Stretch::Normal,
    style: iced::font::Style::Normal,
};
pub const PROSE: Font = Font {
    family: Family::Name("Segoe UI"),
    weight: Weight::Normal,
    stretch: iced::font::Stretch::Normal,
    style: iced::font::Style::Normal,
};

pub const R_CRISP: f32 = 3.0;

pub fn lerp_color(a: Color, b: Color, t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    Color::from_rgb(
        a.r + (b.r - a.r) * t,
        a.g + (b.g - a.g) * t,
        a.b + (b.b - a.b) * t,
    )
}

pub fn nebula_color(p: f32, th: GTheme) -> Color {
    let stops = [th.accent, th.accent_soft, th.success, th.warning, th.error, th.accent];
    let p = p.rem_euclid(1.0);
    let scaled = p * (stops.len() - 1) as f32;
    let i = (scaled.floor() as usize).min(stops.len() - 2);
    lerp_color(stops[i], stops[i + 1], scaled - i as f32)
}

pub fn pill<'a, M: 'a>(label: impl Into<String>, bg: Color, fg: Color) -> Element<'a, M> {
    container(text(label.into()).font(MONO_BOLD).size(10.0).color(fg))
        .padding([2, 5])
        .style(move |_| container::Style {
            background: Some(Background::Color(bg)),
            border: Border {
                color: bg,
                width: 0.0,
                radius: R_CRISP.into(),
            },
            ..Default::default()
        })
        .into()
}

pub fn dot<'a, M: 'a>(size: f32, col: Color) -> Element<'a, M> {
    container(Space::new(size, size))
        .style(move |_| container::Style {
            background: Some(Background::Color(col)),
            border: Border {
                color: col,
                width: 0.0,
                radius: (size * 0.5).into(),
            },
            ..Default::default()
        })
        .into()
}

pub fn hairline<'a, M: 'a>(col: Color) -> Element<'a, M> {
    container(Space::new(Length::Fill, 1))
        .style(move |_| container::Style {
            background: Some(Background::Color(Color { a: 0.40, ..col })),
            ..Default::default()
        })
        .into()
}

pub fn panel_style(bg: Color, border_color: Color) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(Background::Color(bg)),
        border: Border {
            color: border_color,
            width: 1.0,
            radius: R_CRISP.into(),
        },
        ..Default::default()
    }
}

pub fn transparent_btn(
    hover_bg: Color,
    border: Color,
) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        button::Style {
            background: Some(Background::Color(if hovered {
                hover_bg
            } else {
                Color::TRANSPARENT
            })),
            text_color: Color::WHITE,
            border: Border {
                color: if hovered { border } else { Color::TRANSPARENT },
                width: 1.0,
                radius: R_CRISP.into(),
            },
            ..Default::default()
        }
    }
}

pub fn solid_btn(bg: Color, fg: Color) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        button::Style {
            background: Some(Background::Color(if hovered {
                lerp_color(bg, Color::WHITE, 0.14)
            } else {
                bg
            })),
            text_color: fg,
            border: Border {
                color: bg,
                width: 0.0,
                radius: R_CRISP.into(),
            },
            ..Default::default()
        }
    }
}

pub fn input_style(th: GTheme) -> impl Fn(&Theme, iced::widget::text_input::Status) -> iced::widget::text_input::Style {
    move |_, status| {
        let focused = matches!(status, iced::widget::text_input::Status::Focused);
        iced::widget::text_input::Style {
            background: Background::Color(th.bg_void),
            border: Border {
                color: if focused { th.accent_soft } else { th.muted },
                width: 1.0,
                radius: R_CRISP.into(),
            },
            icon: th.muted,
            placeholder: th.muted,
            value: th.text,
            selection: Color { a: 0.30, ..th.accent },
        }
    }
}

pub fn input_style_bare(th: GTheme) -> impl Fn(&Theme, iced::widget::text_input::Status) -> iced::widget::text_input::Style {
    move |_, _| iced::widget::text_input::Style {
        background: Background::Color(Color::TRANSPARENT),
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 0.0.into(),
        },
        icon: th.muted,
        placeholder: th.muted,
        value: th.text,
        selection: Color { a: 0.30, ..th.accent },
    }
}

pub fn cosmic_scroll_style(th: GTheme) -> impl Fn(&Theme, scrollable::Status) -> scrollable::Style {
    move |_, status| {
        let hovered = matches!(
            status,
            scrollable::Status::Hovered { .. } | scrollable::Status::Dragged { .. }
        );
        let rail = scrollable::Rail {
            background: Some(Background::Color(Color { a: 0.25, ..th.bg_void })),
            border: Border::default(),
            scroller: scrollable::Scroller {
                color: if hovered {
                    th.accent_soft
                } else {
                    Color { a: 0.55, ..th.accent }
                },
                border: Border {
                    color: Color::TRANSPARENT,
                    width: 0.0,
                    radius: 2.0.into(),
                },
            },
        };
        scrollable::Style {
            container: container::Style::default(),
            vertical_rail: rail,
            horizontal_rail: rail,
            gap: None,
        }
    }
}

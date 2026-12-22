use gpui::{App, Global, Hsla, WindowAppearance, WindowBackgroundAppearance, hsla};

use crate::color::Color;
use crate::settings::{Accent, Appearance, Settings};

#[derive(Clone, Copy)]
pub struct Theme {
    pub dark: bool,
    pub background: Hsla,
    pub footer: Hsla,
    /// Behind cards and code.
    pub raised: Hsla,
    pub menu: Hsla,
    pub key: Hsla,
    pub hover: Hsla,
    pub active: Hsla,
    pub text: Hsla,
    pub secondary: Hsla,
    pub tertiary: Hsla,
    pub accent: Hsla,
    pub on_accent: Hsla,
    /// Behind selected text.
    pub selection: Hsla,
    /// Behind text that matches the search.
    pub mark: Hsla,
    pub danger: Hsla,
    pub border: Hsla,
}

impl Global for Theme {}

pub const BACKGROUND: WindowBackgroundAppearance = if cfg!(target_os = "linux") {
    // For the round corners and the shadow, which Magpie draws itself.
    WindowBackgroundAppearance::Transparent
} else {
    WindowBackgroundAppearance::Opaque
};

fn oklch(lightness: f32, chroma: f32, hue: f32, alpha: f32) -> Hsla {
    Color::from_oklch(lightness, chroma, hue, alpha).into()
}

fn gray(level: u8) -> Hsla {
    hsla(0., 0., f32::from(level) / 255., 1.)
}

fn hue(accent: Accent) -> f32 {
    match accent {
        Accent::Blue => 260.,
        Accent::Purple => 290.,
        Accent::Pink => 340.,
        Accent::Red => 25.,
        Accent::Orange => 55.,
        Accent::Green => 150.,
        Accent::Teal => 195.,
    }
}

pub fn accent_color(accent: Accent, dark: bool) -> Hsla {
    if dark {
        oklch(0.68, 0.17, hue(accent), 1.)
    } else {
        oklch(0.56, 0.19, hue(accent), 1.)
    }
}

impl Theme {
    pub fn new(dark: bool, accent: Accent) -> Self {
        let tint = accent_color(accent, dark);
        if dark {
            let ink = |alpha| oklch(1., 0., 0., alpha);
            Self {
                dark,
                background: gray(0x1f),
                footer: gray(0x19),
                // This comes out as #2a2a2a.
                raised: ink(0.05),
                menu: gray(0x28),
                key: ink(0.09),
                hover: ink(0.05),
                active: ink(0.11),
                text: ink(0.93),
                secondary: ink(0.6),
                tertiary: ink(0.42),
                accent: tint,
                on_accent: oklch(1., 0., 0., 1.),
                selection: tint.opacity(0.45),
                mark: tint.opacity(0.32),
                danger: oklch(0.7, 0.18, 25., 1.),
                border: ink(0.09),
            }
        } else {
            let ink = |alpha| hsla(0., 0., 0., alpha);
            Self {
                dark,
                background: gray(0xff),
                footer: gray(0xff),
                // This comes out as #f3f3f3, and what is active as #e5e5e5.
                raised: ink(0.047),
                menu: gray(0xff),
                key: ink(0.07),
                hover: ink(0.04),
                active: ink(0.102),
                text: ink(0.902),
                secondary: ink(0.6),
                tertiary: ink(0.53),
                accent: tint,
                on_accent: oklch(1., 0., 0., 1.),
                selection: tint.opacity(0.28),
                mark: tint.opacity(0.2),
                danger: oklch(0.56, 0.21, 25., 1.),
                border: ink(0.095),
            }
        }
    }

    /// Makes the theme follow the settings, and the system where they say so.
    pub fn apply(settings: &Settings, system: WindowAppearance, cx: &mut App) {
        let dark = match settings.appearance {
            Appearance::Dark => true,
            Appearance::Light => false,
            Appearance::System => matches!(
                system,
                WindowAppearance::Dark | WindowAppearance::VibrantDark
            ),
        };
        cx.set_global(Self::new(dark, settings.accent));
    }
}

pub fn theme(cx: &App) -> Theme {
    *cx.global::<Theme>()
}

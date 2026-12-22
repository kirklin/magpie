//! The settings, on a page of their own in the same window.

use gpui::{
    AnyElement, Context, Div, FontWeight, IntoElement, ObjectFit, ScrollHandle, SharedString,
    Subscription, Window, div, img, prelude::*, px,
};
use lucide_icons::Icon;

use super::overlay::app_name;
use super::{MainWindow, Page, drags_window};
use crate::app::{self, change_settings, magpie, strings};
use crate::images::{Loaded, Source};
use crate::settings::{Accent, Appearance, DefaultAction, Settings};
use crate::shortcut::Setup;
use crate::strings::{Language, fill};
use crate::theme::{Theme, accent_color, theme};
use crate::widgets::{Tone, button, cap, icon, keeps_focus, segments, switch};
use crate::{login, shortcut};

const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");

pub struct State {
    launches_at_login: bool,
    recording: Option<Subscription>,
    /// Why the shortcut that was pressed last does not work.
    problem: Option<SharedString>,
    scroll: ScrollHandle,
}

impl State {
    pub fn new() -> Self {
        Self {
            launches_at_login: login::is_enabled(),
            recording: None,
            problem: None,
            scroll: ScrollHandle::new(),
        }
    }
}

impl MainWindow {
    /// What Magpie is stands at the end of the settings.
    pub(super) fn show_about(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.go_to(Page::Settings, window, cx);
        self.settings.scroll.scroll_to_bottom();
    }

    /// The next keys pressed become the shortcut.
    fn record_shortcut(&mut self, cx: &mut Context<Self>) {
        // Pressing the current one would otherwise close the window.
        app::suspend_shortcut(cx);
        self.settings.problem = None;
        let this = cx.weak_entity();
        self.settings.recording = Some(cx.intercept_keystrokes(move |event, _, cx| {
            cx.stop_propagation();
            let keystroke = event.keystroke.clone();
            let _ = this.update(cx, |this, cx| {
                if keystroke.key == "escape" {
                    this.stop_recording(cx);
                    return;
                }
                let Some(shortcut) = shortcut::from_keystroke(&keystroke) else {
                    return;
                };
                match app::set_shortcut(&shortcut, cx) {
                    Ok(()) => {
                        change_settings(|settings| settings.shortcut = shortcut, cx);
                        this.settings.recording = None;
                    }
                    Err(error) => {
                        log::warn!("cannot use {shortcut}: {error:#}");
                        this.settings.problem = Some(strings(cx).shortcut_failed.into());
                        this.stop_recording(cx);
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Goes back to the shortcut that is stored.
    pub(super) fn stop_recording(&mut self, cx: &mut Context<Self>) {
        if self.settings.recording.take().is_some() {
            app::restore_shortcut(cx);
            cx.notify();
        }
    }

    pub(super) fn render_settings(&mut self, _: &mut Window, cx: &mut Context<Self>) -> Div {
        let theme = theme(cx);
        let strings = strings(cx);
        let settings = magpie(cx).settings.clone();
        let sections = [
            self.render_general(&settings, cx),
            self.render_look(&settings, cx),
            self.render_limits(&settings, cx),
            self.render_privacy(&settings, cx),
            self.render_data(cx),
            render_about(cx),
        ];
        div()
            .key_context("Settings")
            .size_full()
            .flex()
            .flex_col()
            .child(
                drags_window(div())
                    .h(px(54.))
                    .flex_none()
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        keeps_focus(div().id("back"))
                            .size(px(30.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(7.))
                            .hover(|this| this.bg(theme.hover))
                            .child(icon(Icon::ArrowLeft, 17., theme.secondary))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.go_to(Page::History, window, cx);
                            })),
                    )
                    .child(
                        div()
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(strings.settings),
                    ),
            )
            .child(
                div()
                    .id("settings-page")
                    .track_scroll(&self.settings.scroll)
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(
                        div()
                            .mx_auto()
                            .w_full()
                            .max_w(px(620.))
                            .px(px(20.))
                            .py(px(20.))
                            .flex()
                            .flex_col()
                            .gap(px(22.))
                            .children(sections),
                    ),
            )
    }

    fn render_general(&self, settings: &Settings, cx: &mut Context<Self>) -> Div {
        let theme = theme(cx);
        let strings = strings(cx);
        let this = cx.entity();
        let login = switch(
            "login",
            self.settings.launches_at_login,
            cx,
            move |_, _, cx| {
                this.update(cx, |this, cx| {
                    let enabled = !this.settings.launches_at_login;
                    match login::set_enabled(enabled) {
                        Ok(()) => this.settings.launches_at_login = enabled,
                        Err(error) => this.fail(&error, cx),
                    }
                    cx.notify();
                });
            },
        );
        let tray = switch("tray", settings.show_tray_icon, cx, |_, _, cx| {
            change_settings(
                |settings| settings.show_tray_icon = !settings.show_tray_icon,
                cx,
            );
        });
        let double_click = segments(
            "double-click",
            [
                (DefaultAction::Paste, strings.double_click_paste.into()),
                (DefaultAction::Copy, strings.double_click_copy.into()),
            ],
            settings.default_action,
            cx,
            |action, _, cx| change_settings(|settings| settings.default_action = action, cx),
        );
        let hint = self
            .settings
            .problem
            .clone()
            .unwrap_or(strings.shortcut_hint.into());
        let shortcut = match app::shortcut_setup(cx) {
            Setup::Recorded => line(
                strings.shortcut,
                Some(hint),
                self.render_recorder(&settings.shortcut, cx),
                &theme,
            ),
            Setup::Desktop {
                keys,
                can_configure,
                command,
            } => {
                let hint = match keys {
                    Some(_) => strings.shortcut_desktop.into(),
                    None => fill(strings.shortcut_manual, &[&command]).into(),
                };
                let change = can_configure.then(|| {
                    let label = strings.shortcut_change;
                    button("change-shortcut", label, Tone::Plain, cx, |_, _, cx| {
                        app::configure_shortcut(cx);
                    })
                });
                let control = div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(8.))
                    .children(keys.map(|keys| cap(keys, &theme)))
                    .children(change);
                line(strings.shortcut, Some(hint), control, &theme)
            }
        };
        section(
            strings.general,
            [
                shortcut,
                line(strings.launch_at_login, None, login, &theme),
                line(
                    strings.tray_icon,
                    Some(strings.tray_icon_hint.into()),
                    tray,
                    &theme,
                ),
                line(strings.double_click, None, double_click, &theme),
            ],
            &theme,
        )
    }

    fn render_recorder(&self, shortcut: &str, cx: &mut Context<Self>) -> AnyElement {
        let theme = theme(cx);
        let recording = self.settings.recording.is_some();
        keeps_focus(div().id("recorder"))
            .h(px(32.))
            .px(px(8.))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(3.))
            .rounded(px(8.))
            .border_1()
            .border_color(if recording {
                theme.accent
            } else {
                theme.border
            })
            .bg(theme.raised)
            .hover(|this| this.bg(theme.hover))
            .map(|this| {
                if recording {
                    this.text_size(px(12.))
                        .text_color(theme.secondary)
                        .child(strings(cx).shortcut_recording)
                } else {
                    this.children(
                        shortcut::caps(shortcut)
                            .into_iter()
                            .map(|key| cap(key, &theme)),
                    )
                }
            })
            .on_click(cx.listener(|this, _, _, cx| {
                if this.settings.recording.is_some() {
                    this.stop_recording(cx);
                } else {
                    this.record_shortcut(cx);
                }
            }))
            .into_any_element()
    }

    fn render_look(&self, settings: &Settings, cx: &mut Context<Self>) -> Div {
        let theme = theme(cx);
        let strings = strings(cx);
        let language = segments(
            "language",
            [
                (Language::Chinese, "中文".into()),
                (Language::English, "English".into()),
            ],
            settings.language,
            cx,
            |language, _, cx| change_settings(|settings| settings.language = language, cx),
        );
        let appearance = segments(
            "theme",
            [
                (Appearance::System, strings.theme_system.into()),
                (Appearance::Light, strings.theme_light.into()),
                (Appearance::Dark, strings.theme_dark.into()),
            ],
            settings.appearance,
            cx,
            |appearance, _, cx| change_settings(|settings| settings.appearance = appearance, cx),
        );
        let accents = div().flex().gap(px(8.)).children(Accent::ALL.map(|accent| {
            let color = accent_color(accent, theme.dark);
            let picked = accent == settings.accent;
            keeps_focus(div().id(("accent", accent as usize)))
                .size(px(22.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(color)
                .hover(|this| this.opacity(0.85))
                .when(picked, |this| {
                    this.child(icon(Icon::Check, 13., gpui::white()))
                })
                .on_click(move |_, _, cx| change_settings(|settings| settings.accent = accent, cx))
        }));
        section(
            strings.look,
            [
                line(strings.theme, None, appearance, &theme),
                line(strings.accent, None, accents, &theme),
                line(strings.language, None, language, &theme),
            ],
            &theme,
        )
    }

    fn render_limits(&self, settings: &Settings, cx: &mut Context<Self>) -> Div {
        let theme = theme(cx);
        let strings = strings(cx);
        let options = |values: [i64; 5], unit: &'static str| {
            values.map(|value| {
                let label = if value > 0 {
                    fill(unit, &[&value.to_string()]).into()
                } else {
                    SharedString::from(strings.unlimited)
                };
                (value, label)
            })
        };
        let entries = segments(
            "entries",
            options([500, 1000, 5000, 10000, -1], strings.entries),
            settings.max_entries.max(-1),
            cx,
            |value, _, cx| change_settings(|settings| settings.max_entries = value, cx),
        );
        let days = segments(
            "days",
            options([7, 30, 90, 365, -1], strings.days),
            settings.retention_days.max(-1),
            cx,
            |value, _, cx| change_settings(|settings| settings.retention_days = value, cx),
        );
        section(
            strings.history,
            [
                line(strings.keep_entries, None, entries, &theme),
                line(strings.keep_for, None, days, &theme),
            ],
            &theme,
        )
    }

    fn render_privacy(&self, settings: &Settings, cx: &mut Context<Self>) -> Div {
        let theme = theme(cx);
        let strings = strings(cx);
        let heading = line(
            strings.excluded_apps,
            Some(if magpie(cx).platform.knows_apps() {
                strings.excluded_apps_hint.into()
            } else {
                strings.excluded_apps_unknown.into()
            }),
            div(),
            &theme,
        );
        let apps = settings
            .excluded_apps
            .iter()
            .enumerate()
            .map(|(index, id)| {
                let picture = self.images.update(cx, |images, cx| {
                    images.get(Source::App(id.clone().into()), 40, cx)
                });
                let picture = match picture {
                    Loaded::Ready(picture) => img(picture.image)
                        .size(px(20.))
                        .object_fit(ObjectFit::Contain)
                        .into_any_element(),
                    _ => icon(Icon::AppWindow, 18., theme.tertiary).into_any_element(),
                };
                let name = app_name(id, cx);
                let remove = keeps_focus(div().id(("remove-app", index)))
                    .size(px(26.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .hover(|this| this.bg(theme.hover))
                    .child(icon(Icon::X, 14., theme.secondary))
                    .on_click(move |_, _, cx| {
                        change_settings(
                            |settings| {
                                settings.excluded_apps.remove(index);
                            },
                            cx,
                        );
                    });
                row(&theme)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(9.))
                            .child(picture)
                            .child(div().min_w_0().truncate().child(name)),
                    )
                    .child(remove)
            });
        let rows: Vec<Div> = [heading].into_iter().chain(apps).collect();
        section(strings.privacy, rows, &theme)
    }

    fn render_data(&self, cx: &mut Context<Self>) -> Div {
        let theme = theme(cx);
        let strings = strings(cx);
        let this = cx.entity();
        section(
            strings.data,
            [
                line(
                    strings.export,
                    Some(strings.export_hint.into()),
                    button(
                        "export",
                        strings.export_button,
                        Tone::Plain,
                        cx,
                        |_, window, cx| {
                            app::export(window, cx);
                        },
                    ),
                    &theme,
                ),
                line(
                    strings.import,
                    Some(strings.import_hint.into()),
                    button(
                        "import",
                        strings.import_button,
                        Tone::Plain,
                        cx,
                        |_, window, cx| {
                            app::import(window, cx);
                        },
                    ),
                    &theme,
                ),
                line(
                    strings.clear_all,
                    Some(strings.clear_hint.into()),
                    button(
                        "clear-all",
                        strings.clear,
                        Tone::Danger,
                        cx,
                        move |_, window, cx| {
                            this.update(cx, |this, cx| this.open_clear(window, cx));
                        },
                    ),
                    &theme,
                ),
            ],
            &theme,
        )
    }
}

fn render_about(cx: &mut Context<MainWindow>) -> Div {
    let theme = theme(cx);
    let strings = strings(cx);
    div()
        .pt(px(6.))
        .pb(px(10.))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(4.))
        .text_size(px(12.))
        .text_color(theme.tertiary)
        .child(img(app::logo()).size(px(48.)).mb(px(4.)))
        .child(
            div()
                .text_size(px(13.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.text)
                .child(concat!("Magpie ", env!("CARGO_PKG_VERSION"))),
        )
        .child(strings.tagline)
        .child(
            keeps_focus(div().id("repository"))
                .text_color(theme.accent)
                .hover(|this| this.opacity(0.8))
                .child(REPOSITORY.trim_start_matches("https://"))
                .on_click(|_, _, cx| cx.open_url(REPOSITORY)),
        )
}

fn row(theme: &Theme) -> Div {
    div()
        .min_h(px(46.))
        .px(px(14.))
        .py(px(8.))
        .flex()
        .items_center()
        .gap(px(16.))
        .border_color(theme.border)
}

fn line(
    name: &'static str,
    hint: Option<SharedString>,
    control: impl IntoElement,
    theme: &Theme,
) -> Div {
    row(theme)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(name)
                .children(hint.map(|hint| {
                    div()
                        .text_size(px(12.))
                        .line_height(px(17.))
                        .text_color(theme.tertiary)
                        .child(hint)
                })),
        )
        .child(control)
}

fn section(name: &'static str, rows: impl IntoIterator<Item = Div>, theme: &Theme) -> Div {
    let rows = rows.into_iter().enumerate();
    div()
        .flex()
        .flex_col()
        .gap(px(7.))
        .child(
            div()
                .px(px(4.))
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.secondary)
                .child(name),
        )
        .child(
            div()
                .rounded(px(10.))
                .bg(theme.raised)
                .border_1()
                .border_color(theme.border)
                .overflow_hidden()
                .children(rows.map(|(index, row)| row.when(index > 0, |this| this.border_t_1()))),
        )
}

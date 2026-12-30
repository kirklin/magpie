//! The settings, on a page of their own in the same window.

use gpui::{
    App, Context, Div, ElementId, FontWeight, IntoElement, ObjectFit, SharedString, Stateful,
    Subscription, Window, deferred, div, img, prelude::*, px, relative,
};
use lucide_icons::Icon;

use super::overlay::{Overlay, app_name, menu_item};
use super::{MainWindow, Page, drags_window};
use crate::app::{self, change_settings, magpie, strings};
use crate::images::{Loaded, Source};
use crate::settings::{Accent, Appearance, DefaultAction, Settings};
use crate::shortcut::Setup;
use crate::strings::{Language, Strings, fill};
use crate::theme::{Theme, accent_color, theme};
use crate::update::{self, State as Update};
use crate::widgets::{
    Tone, appear, button, cap, floating, icon, keeps_focus, stands_alone, switch,
};
use crate::{login, shortcut};

const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");
const TABS_WIDTH: f32 = 196.;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Tab {
    General,
    Look,
    Shortcuts,
    History,
    Privacy,
    About,
}

impl Tab {
    const ALL: [Self; 6] = [
        Self::General,
        Self::Look,
        Self::Shortcuts,
        Self::History,
        Self::Privacy,
        Self::About,
    ];

    pub(super) fn step(self, by: isize) -> Self {
        let index = (self as usize).saturating_add_signed(by);
        Self::ALL[index.min(Self::ALL.len() - 1)]
    }

    fn name(self, strings: &Strings) -> &'static str {
        match self {
            Self::General => strings.general,
            Self::Look => strings.look,
            Self::Shortcuts => strings.shortcuts,
            Self::History => strings.history,
            Self::Privacy => strings.privacy,
            Self::About => strings.about,
        }
    }

    fn icon(self) -> Icon {
        match self {
            Self::General => Icon::Settings2,
            Self::Look => Icon::Palette,
            Self::Shortcuts => Icon::Keyboard,
            Self::History => Icon::History,
            Self::Privacy => Icon::ShieldCheck,
            Self::About => Icon::Info,
        }
    }
}

const ENTRIES: [i64; 5] = [500, 1000, 5000, 10000, -1];
const DAYS: [i64; 5] = [7, 30, 90, 365, -1];

/// A setting with a menu of values.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Choice {
    DoubleClick,
    Language,
    Entries,
    Days,
}

impl Choice {
    pub(super) fn count(self) -> usize {
        match self {
            Self::DoubleClick | Self::Language => 2,
            Self::Entries => ENTRIES.len(),
            Self::Days => DAYS.len(),
        }
    }

    /// Changes `settings` to the value at `index` of the menu.
    fn pick(self, index: usize, settings: &mut Settings) {
        match self {
            Self::DoubleClick => {
                settings.default_action = [DefaultAction::Paste, DefaultAction::Copy][index];
            }
            Self::Language => settings.language = [Language::Chinese, Language::English][index],
            Self::Entries => settings.max_entries = ENTRIES[index],
            Self::Days => settings.retention_days = DAYS[index],
        }
    }

    /// What `settings` say, which the menu may not offer.
    fn value(self, settings: &Settings, strings: &Strings) -> SharedString {
        let amount = |value: i64, unit| {
            if value > 0 {
                fill(unit, &[&value.to_string()]).into()
            } else {
                strings.unlimited.into()
            }
        };
        match self {
            Self::DoubleClick => match settings.default_action {
                DefaultAction::Paste => strings.double_click_paste.into(),
                DefaultAction::Copy => strings.double_click_copy.into(),
            },
            Self::Language => match settings.language {
                Language::Chinese => "中文".into(),
                Language::English => "English".into(),
            },
            Self::Entries => amount(settings.max_entries, strings.entries),
            Self::Days => amount(settings.retention_days, strings.days),
        }
    }

    /// The values in the menu.
    fn values(self, settings: &Settings, strings: &Strings) -> Vec<SharedString> {
        let mut settings = settings.clone();
        (0..self.count())
            .map(|index| {
                self.pick(index, &mut settings);
                self.value(&settings, strings)
            })
            .collect()
    }
}

pub struct State {
    launches_at_login: bool,
    recording: Option<Subscription>,
    /// Why the shortcut that was pressed last does not work.
    problem: Option<SharedString>,
}

impl State {
    pub fn new() -> Self {
        Self {
            launches_at_login: login::is_enabled(),
            recording: None,
            problem: None,
        }
    }
}

impl MainWindow {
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

    pub(super) fn render_settings(&mut self, tab: Tab, cx: &mut Context<Self>) -> Div {
        let theme = theme(cx);
        let strings = strings(cx);
        let settings = magpie(cx).settings.clone();
        let content = match tab {
            Tab::General => self.render_general(&settings, cx),
            Tab::Look => render_look(&settings, cx),
            Tab::Shortcuts => self.render_shortcuts(&settings, cx),
            Tab::History => self.render_limits(&settings, cx),
            Tab::Privacy => self.render_privacy(&settings, cx),
            Tab::About => render_about(&settings, cx),
        };
        let tabs = Tab::ALL.map(|other| {
            keeps_focus(div().id(("tab", other as usize)))
                .h(px(34.))
                .px(px(10.))
                .flex()
                .flex_none()
                .items_center()
                .gap(px(11.))
                .rounded(px(8.))
                .when(other == tab, |this| this.bg(theme.active))
                .when(other != tab, |this| this.hover(|this| this.bg(theme.hover)))
                .child(icon(other.icon(), 16., theme.text))
                .child(div().min_w_0().truncate().child(other.name(strings)))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.go_to(Page::Settings(other), window, cx);
                }))
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .text_size(px(14.))
            .line_height(px(20.))
            .child(
                drags_window(div())
                    .h(px(54.))
                    .flex_none()
                    .pl(px(22.))
                    .pr(px(12.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(strings.settings),
                    )
                    .child(
                        stands_alone(div().id("back"))
                            .size(px(30.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(7.))
                            .hover(|this| this.bg(theme.hover))
                            .child(icon(Icon::X, 18., theme.text))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.go_to(Page::History, window, cx);
                            })),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(
                        div()
                            .w(px(TABS_WIDTH))
                            .flex_none()
                            .h_full()
                            .p(px(12.))
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .border_r_1()
                            .border_color(theme.border)
                            .children(tabs),
                    )
                    .child(
                        div()
                            // Every page starts at its top.
                            .id(("settings", tab as usize))
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .overflow_y_scroll()
                            .child(div().w_full().px(px(28.)).py(px(8.)).child(content)),
                    ),
            )
    }

    /// What a setting is set to. Clicking it opens the menu of its values.
    fn render_choice(&self, choice: Choice, settings: &Settings, cx: &mut Context<Self>) -> Div {
        let theme = theme(cx);
        let strings = strings(cx);
        let value = choice.value(settings, strings);
        let open = match self.overlay {
            Some(Overlay::Choices {
                choice: open,
                selected,
            }) if open == choice => Some(selected),
            _ => None,
        };
        let menu = open.map(|selected| {
            let items = choice.values(settings, strings).into_iter().enumerate();
            let items = items.map(|(index, label)| {
                let picked = label == value;
                menu_item(("choice", index), index == selected, &theme)
                    .child(div().flex_1().child(label))
                    .when(picked, |this| {
                        this.child(icon(Icon::Check, 15., theme.accent))
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.choose(choice, index, window, cx);
                    }))
            });
            let menu = stands_alone(floating(&theme))
                .min_w(px(180.))
                .p(px(6.))
                .flex()
                .flex_col()
                .children(items);
            // Above what closes it when something else is clicked.
            deferred(
                div()
                    .absolute()
                    .top(px(36.))
                    .right_0()
                    .child(appear(menu, "choices", -6.)),
            )
        });
        div()
            .relative()
            .flex_none()
            // The words end where the switches do.
            .mr(px(-10.))
            .child(
                control(("choose", choice as usize), &theme)
                    .when(open.is_some(), |this| this.bg(theme.active))
                    .gap(px(8.))
                    .child(value)
                    .child(icon(Icon::ChevronDown, 14., theme.secondary))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let settings = &magpie(cx).settings;
                        let value = choice.value(settings, strings);
                        let values = choice.values(settings, strings);
                        let selected = values.iter().position(|other| *other == value);
                        this.overlay = Some(Overlay::Choices {
                            choice,
                            selected: selected.unwrap_or(0),
                        });
                        cx.notify();
                    })),
            )
            .children(menu)
    }

    pub(super) fn choose(
        &mut self,
        choice: Choice,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_overlay(window, cx);
        change_settings(|settings| choice.pick(index, settings), cx);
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
        let double_click = self.render_choice(Choice::DoubleClick, settings, cx);
        let language = self.render_choice(Choice::Language, settings, cx);
        rows(
            [
                line(strings.launch_at_login, None, login, &theme),
                line(
                    strings.tray_icon,
                    Some(strings.tray_icon_hint.into()),
                    tray,
                    &theme,
                ),
                line(strings.double_click, None, double_click, &theme),
                line(strings.language, None, language, &theme),
            ],
            &theme,
        )
    }

    fn render_shortcuts(&self, settings: &Settings, cx: &mut Context<Self>) -> Div {
        let theme = theme(cx);
        let strings = strings(cx);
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
        rows([shortcut], &theme)
    }

    fn render_recorder(&self, shortcut: &str, cx: &mut Context<Self>) -> Stateful<Div> {
        let theme = theme(cx);
        control("recorder", &theme)
            .mr(px(-10.))
            .gap(px(3.))
            .map(|this| {
                if self.settings.recording.is_some() {
                    this.bg(theme.active)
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
    }

    fn render_limits(&self, settings: &Settings, cx: &mut Context<Self>) -> Div {
        let theme = theme(cx);
        let strings = strings(cx);
        let this = cx.entity();
        let entries = self.render_choice(Choice::Entries, settings, cx);
        let days = self.render_choice(Choice::Days, settings, cx);
        let export = button(
            "export",
            strings.export_button,
            Tone::Plain,
            cx,
            |_, window, cx| app::export(window, cx),
        );
        let import = button(
            "import",
            strings.import_button,
            Tone::Plain,
            cx,
            |_, window, cx| app::import(window, cx),
        );
        let clear = button(
            "clear-all",
            strings.clear_button,
            Tone::Careful,
            cx,
            move |_, window, cx| this.update(cx, |this, cx| this.open_clear(window, cx)),
        );
        let limits = [
            line(strings.keep_entries, None, entries, &theme),
            line(strings.keep_for, None, days, &theme),
        ];
        let data = [
            line(
                strings.export,
                Some(strings.export_hint.into()),
                export,
                &theme,
            ),
            line(
                strings.import,
                Some(strings.import_hint.into()),
                import,
                &theme,
            ),
            line(
                strings.clear_history,
                Some(strings.clear_hint.into()),
                clear,
                &theme,
            ),
        ];
        div()
            .child(rows(limits, &theme))
            .child(
                div()
                    .pt(px(26.))
                    .pb(px(4.))
                    .text_size(px(15.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(strings.data),
            )
            .child(rows(data, &theme))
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
                    .size(px(28.))
                    .mr(px(-6.))
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .rounded(px(7.))
                    .hover(|this| this.bg(theme.hover))
                    .child(icon(Icon::X, 15., theme.secondary))
                    .on_click(move |_, _, cx| {
                        change_settings(
                            |settings| {
                                settings.excluded_apps.remove(index);
                            },
                            cx,
                        );
                    });
                row()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .child(picture)
                            .child(div().min_w_0().truncate().child(name)),
                    )
                    .child(remove)
            });
        let all: Vec<Div> = [heading].into_iter().chain(apps).collect();
        rows(all, &theme)
    }
}

fn render_look(settings: &Settings, cx: &App) -> Div {
    let theme = theme(cx);
    let strings = strings(cx);
    let appearances = [
        (Appearance::Light, strings.theme_light),
        (Appearance::Dark, strings.theme_dark),
        (Appearance::System, strings.theme_system),
    ]
    .map(|(appearance, name)| render_appearance(appearance, name, settings, &theme));
    let accents = div()
        .flex()
        .flex_none()
        .gap(px(10.))
        .children(Accent::ALL.map(|accent| {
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
    let pictures = div()
        .pt(px(16.))
        .pb(px(18.))
        .flex()
        .flex_col()
        .gap(px(12.))
        .child(strings.theme)
        .child(div().flex().gap(px(16.)).children(appearances));
    rows(
        [pictures, line(strings.accent, None, accents, &theme)],
        &theme,
    )
}

/// A choice of theme, shown by what Magpie looks like in it.
fn render_appearance(
    appearance: Appearance,
    name: &'static str,
    settings: &Settings,
    theme: &Theme,
) -> Stateful<Div> {
    let picked = appearance == settings.appearance;
    let picture = |dark| miniature(&Theme::new(dark, settings.accent));
    let picture = match appearance {
        Appearance::Light => picture(false),
        Appearance::Dark => picture(true),
        // Half of each, as if one picture was slid over the other.
        Appearance::System => {
            let half = || {
                div()
                    .absolute()
                    .top_0()
                    .h_full()
                    .w(relative(0.5))
                    .overflow_hidden()
            };
            let whole = || div().absolute().top_0().h_full().w(relative(2.));
            div()
                .size_full()
                .relative()
                .child(
                    half()
                        .left_0()
                        .child(whole().left_0().child(picture(false))),
                )
                .child(
                    half()
                        .right_0()
                        .child(whole().right_0().child(picture(true))),
                )
        }
    };
    keeps_focus(div().id(("appearance", appearance as usize)))
        .group("appearance")
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(7.))
        .child(
            div()
                .w_full()
                .h(px(108.))
                .p(px(2.))
                .rounded(px(11.))
                .border_2()
                .border_color(if picked {
                    theme.accent
                } else {
                    gpui::transparent_black()
                })
                .when(!picked, |this| {
                    this.group_hover("appearance", |this| this.border_color(theme.active))
                })
                .child(picture),
        )
        .child(
            div()
                .text_size(px(12.))
                .text_color(if picked { theme.text } else { theme.secondary })
                .when(picked, |this| this.font_weight(FontWeight::MEDIUM))
                .child(name),
        )
        .on_click(move |_, _, cx| {
            change_settings(|settings| settings.appearance = appearance, cx);
        })
}

/// The main window, small and without words.
fn miniature(theme: &Theme) -> Div {
    let bar = |width: f32, color| div().h(px(4.)).w(relative(width)).rounded_full().bg(color);
    let entry = |width: f32, picked: bool| {
        div()
            .h(px(13.))
            .px(px(4.))
            .flex()
            .items_center()
            .gap(px(4.))
            .rounded(px(3.))
            .when(picked, |this| this.bg(theme.active))
            .child(
                div()
                    .size(px(6.))
                    .flex_none()
                    .rounded(px(2.))
                    .bg(if picked { theme.accent } else { theme.tertiary }),
            )
            .child(bar(width, if picked { theme.secondary } else { theme.key }))
    };
    let key = || div().w(px(9.)).h(px(5.)).rounded(px(2.)).bg(theme.key);
    div()
        .size_full()
        .flex()
        .flex_col()
        .rounded(px(7.))
        .border_1()
        .border_color(theme.border)
        .bg(theme.background)
        .child(
            div()
                .h(px(17.))
                .px(px(8.))
                .flex()
                .flex_none()
                .items_center()
                .gap(px(5.))
                .border_b_1()
                .border_color(theme.border)
                .child(div().size(px(5.)).rounded_full().bg(theme.tertiary))
                .child(bar(0.3, theme.key)),
        )
        .child(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .child(
                    div()
                        .w(relative(0.42))
                        .p(px(4.))
                        .flex()
                        .flex_col()
                        .gap(px(1.))
                        .border_r_1()
                        .border_color(theme.border)
                        .child(entry(0.7, true))
                        .child(entry(0.5, false))
                        .child(entry(0.8, false))
                        .child(entry(0.6, false)),
                )
                .child(
                    div()
                        .flex_1()
                        .p(px(8.))
                        .flex()
                        .flex_col()
                        .gap(px(5.))
                        .child(bar(0.55, theme.secondary))
                        .child(bar(0.9, theme.key))
                        .child(bar(0.8, theme.key))
                        .child(bar(0.4, theme.key)),
                ),
        )
        .child(
            div()
                .h(px(13.))
                .px(px(6.))
                .flex()
                .flex_none()
                .items_center()
                .gap(px(3.))
                .rounded_b(px(6.))
                .border_t_1()
                .border_color(theme.border)
                .bg(theme.footer)
                .child(div().size(px(5.)).rounded_full().bg(theme.accent))
                .child(div().flex_1())
                .children([key(), key(), key()]),
        )
}

fn render_about(settings: &Settings, cx: &App) -> Div {
    let theme = theme(cx);
    let strings = strings(cx);
    let title = div()
        .py(px(16.))
        .flex()
        .items_center()
        .gap(px(14.))
        .child(img(app::logo()).size(px(52.)).flex_none())
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .text_size(px(17.))
                        .line_height(px(24.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Magpie"),
                )
                .child(div().text_color(theme.secondary).child(strings.tagline)),
        );
    let value = |value: &'static str| div().text_color(theme.secondary).child(value);
    let repository = control("repository", &theme)
        .mr(px(-10.))
        .gap(px(6.))
        .child("GitHub")
        .child(icon(Icon::ArrowUpRight, 14., theme.secondary))
        .on_click(|_, _, cx| cx.open_url(REPOSITORY));
    let (automatic, hint) = if update::is_in_charge() {
        (strings.automatic_updates, strings.automatic_updates_hint)
    } else {
        (strings.automatic_check, strings.automatic_check_hint)
    };
    rows(
        [
            title,
            render_version(cx),
            line(
                automatic,
                Some(hint.into()),
                switch("updates", settings.automatic_updates, cx, |_, _, cx| {
                    change_settings(
                        |settings| settings.automatic_updates = !settings.automatic_updates,
                        cx,
                    );
                }),
                &theme,
            ),
            line(
                strings.license,
                None,
                value(env!("CARGO_PKG_LICENSE")),
                &theme,
            ),
            line(strings.repository, None, repository, &theme),
        ],
        &theme,
    )
}

/// This version, and what is known about a newer one.
fn render_version(cx: &App) -> Div {
    let theme = theme(cx);
    let strings = strings(cx);
    let check = |label| {
        button("check-updates", label, Tone::Plain, cx, |_, _, cx| {
            update::check(cx).detach();
        })
    };
    let get = |label, tone| {
        button("get-update", label, tone, cx, |_, _, cx| {
            app::update_now(cx)
        })
    };
    let (hint, action) = match &magpie(cx).update {
        Update::Unknown => (None, Some(check(strings.check_updates))),
        Update::Checking => (Some(strings.checking_updates.into()), None),
        Update::Current => (
            Some(strings.up_to_date.into()),
            Some(check(strings.check_updates)),
        ),
        Update::Failed => (
            Some(strings.check_failed.into()),
            Some(check(strings.try_again)),
        ),
        Update::Downloading { version, percent } => (
            Some(fill(
                strings.downloading_update,
                &[version, &percent.to_string()],
            )),
            None,
        ),
        Update::Ready(version) => (
            Some(fill(strings.update_ready, &[version])),
            Some(get(strings.restart, Tone::Accent)),
        ),
        Update::Installing(version) => (Some(fill(strings.installing_update, &[version])), None),
        Update::Available { version, failed } => {
            let text = if *failed {
                strings.install_failed
            } else {
                strings.update_available
            };
            (
                Some(fill(text, &[version])),
                Some(get(strings.download_update, Tone::Accent)),
            )
        }
    };
    let control = div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(14.))
        .child(div().text_color(theme.secondary).child(update::VERSION))
        .children(action);
    line(
        strings.version,
        hint.map(SharedString::from),
        control,
        &theme,
    )
}

/// Something at the end of a row that shows a value and can be clicked.
fn control(id: impl Into<ElementId>, theme: &Theme) -> Stateful<Div> {
    let hover = theme.hover;
    keeps_focus(div().id(id))
        .h(px(32.))
        .px(px(10.))
        .flex()
        .flex_none()
        .items_center()
        .rounded(px(8.))
        .hover(move |this| this.bg(hover))
}

fn row() -> Div {
    div()
        .min_h(px(54.))
        .py(px(10.))
        .flex()
        .items_center()
        .gap(px(20.))
}

fn line(
    name: &'static str,
    hint: Option<SharedString>,
    control: impl IntoElement,
    theme: &Theme,
) -> Div {
    row()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(name)
                .children(hint.map(|hint| {
                    div()
                        .text_size(px(13.))
                        .line_height(px(19.))
                        .text_color(theme.secondary)
                        .child(hint)
                })),
        )
        .child(control)
}

/// Rows with fine lines between them.
fn rows(rows: impl IntoIterator<Item = Div>, theme: &Theme) -> Div {
    let line = theme.raised;
    div().flex().flex_col().children(
        rows.into_iter().enumerate().map(move |(index, row)| {
            row.when(index > 0, |this| this.border_t_1().border_color(line))
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_arrow_keys_stop_at_the_first_and_last_page() {
        assert_eq!(Tab::General.step(-1), Tab::General);
        assert_eq!(Tab::General.step(1), Tab::Look);
        assert_eq!(Tab::About.step(1), Tab::About);
        assert!(
            Tab::ALL
                .iter()
                .enumerate()
                .all(|(at, tab)| *tab as usize == at)
        );
    }

    #[test]
    fn menus_show_what_picking_an_entry_sets() {
        let strings = Language::English.strings();
        let mut settings = Settings::default();
        for choice in [
            Choice::DoubleClick,
            Choice::Language,
            Choice::Entries,
            Choice::Days,
        ] {
            let values = choice.values(&settings, strings);
            for (index, value) in values.iter().enumerate() {
                choice.pick(index, &mut settings);
                assert_eq!(choice.value(&settings, strings), *value);
            }
        }
        // Someone may have written another number into the file.
        settings.max_entries = 1234;
        assert_eq!(Choice::Entries.value(&settings, strings), "1234 entries");
    }
}

//! The selected entry, shown as what it is.

mod files;
mod json;
mod link;
mod markdown;
#[cfg(target_os = "macos")]
mod quicklook;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Datelike, Days, Local};
use gpui::{
    AnyElement, App, ClipboardItem, Context, Div, Entity, FontWeight, IntoElement, ObjectFit,
    Pixels, Render, SharedString, Size, Task, UniformListScrollHandle, Window, canvas,
    container_query, div, fill, font, img, prelude::*, px, size, uniform_list,
};
use lucide_icons::Icon;
use unicode_segmentation::UnicodeSegmentation;

use crate::app::{magpie, open_permissions, strings, write_clipboard};
use crate::classify;
use crate::color::Color;
use crate::highlight::{highlight, is_known, language_name};
use crate::images::{Images, Loaded, Picture, Source};
use crate::search::occurrences;
use crate::store::{App as SourceApp, Contents, Detail, Kind};
use crate::strings::{Language, Strings, fill as fill_in};
use crate::text_view::TextView;
use crate::theme::{Theme, theme};
use crate::widgets::{Tone, button, empty, icon, keeps_focus, scroll_thumb, segments};
use files::Content;
use link::Link;
use markdown::Block;

pub const MONOSPACE: &str = if cfg!(target_os = "macos") {
    "Menlo"
} else if cfg!(target_os = "windows") {
    "Consolas"
} else {
    "DejaVu Sans Mono"
};

const PADDING: f32 = 16.;
/// Longer texts are looked into in the background.
const LARGE: usize = 64 * 1024;
/// Colors stop here; longer code stays readable, only plain.
const HIGHLIGHT_LIMIT: usize = 512 * 1024;
/// Laying out Markdown cannot skip what is out of view.
const MARKDOWN_LIMIT: usize = 200 * 1024;
const MARKS: usize = 500;
/// Short code and Markdown are ready before they are first shown.
const HIGHLIGHT_WAIT: Duration = Duration::from_millis(6);
/// Quick Look starts once the selection stays, not while it runs past.
#[cfg(target_os = "macos")]
const QUICK_LOOK_DELAY: Duration = Duration::from_millis(120);

enum Body {
    Nothing,
    Text(Entity<TextView>),
    Code(Entity<TextView>),
    Markdown(Vec<Block>),
    Table(Table),
    Picture(Arc<Path>),
    Color(Color),
    Link(Link),
    Email(SharedString),
    /// A folder's content, or several files at once.
    Files(Vec<Arc<Path>>),
    /// The file as the system shows it.
    System(Arc<Path>),
    Missing,
    Locked,
}

struct Table {
    rows: Arc<[Vec<SharedString>]>,
    widths: Vec<Pixels>,
    scroll: UniformListScrollHandle,
}

/// What a text turned out to be.
enum Shape {
    Plain,
    Code(&'static str),
    Json(String),
    Markdown,
    Table(Vec<Vec<String>>),
}

struct Analysis {
    shape: Shape,
    characters: usize,
    words: usize,
    lines: usize,
}

impl Analysis {
    fn new(text: &str, kind: Kind) -> Self {
        let shape = match kind {
            Kind::Code => match classify::language(text) {
                Some("json") => Shape::Json(json::format(text.trim())),
                Some(language) => Shape::Code(language),
                None => Shape::Plain,
            },
            _ => {
                if let Some(rows) = classify::table(text) {
                    Shape::Table(rows)
                } else if text.len() <= MARKDOWN_LIMIT && classify::is_markdown(text) {
                    Shape::Markdown
                } else {
                    Shape::Plain
                }
            }
        };
        Self {
            shape,
            characters: text.chars().count(),
            words: text.unicode_words().count(),
            lines: text.lines().count(),
        }
    }
}

pub struct Preview {
    images: Entity<Images>,
    detail: Option<Arc<Detail>>,
    query: SharedString,
    analysis: Option<Analysis>,
    content: Option<Content>,
    body: Body,
    /// What the shown content is, such as the language of code.
    caption: Option<SharedString>,
    /// The two ways to show the content, when there are two.
    views: Option<[&'static str; 2]>,
    /// Shows the content as it was copied instead of laid out.
    original: bool,
    /// Something is in front of the preview.
    covered: bool,
    loading: Option<Task<()>>,
    coloring: Option<Task<()>>,
    #[cfg(target_os = "macos")]
    quick_look: Option<std::rc::Rc<quicklook::QuickLook>>,
}

impl Preview {
    pub fn new(images: Entity<Images>, cx: &mut Context<Self>) -> Self {
        cx.observe(&images, |_, _, cx| cx.notify()).detach();
        Self {
            images,
            detail: None,
            query: SharedString::default(),
            analysis: None,
            content: None,
            body: Body::Nothing,
            caption: None,
            views: None,
            original: false,
            covered: false,
            loading: None,
            coloring: None,
            #[cfg(target_os = "macos")]
            quick_look: None,
        }
    }

    pub fn detail(&self) -> Option<&Arc<Detail>> {
        self.detail.as_ref()
    }

    pub fn has_views(&self) -> bool {
        self.views.is_some()
    }

    pub fn selected_text(&self, cx: &App) -> Option<SharedString> {
        match &self.body {
            Body::Text(view) | Body::Code(view) => view.read(cx).selected_text(),
            _ => None,
        }
    }

    /// Native views are always in front, so they hide while a menu is open.
    /// Returns whether this changed, and so whether to draw the preview again.
    pub fn set_covered(&mut self, covered: bool, cx: &mut Context<Self>) -> bool {
        let changed = self.covered != covered;
        if changed {
            self.covered = covered;
            // Another page does not paint the preview, which would do this.
            #[cfg(target_os = "macos")]
            if covered && let Some(quick_look) = &self.quick_look {
                quick_look.place(None);
            }
            cx.notify();
        }
        changed
    }

    pub fn show(
        &mut self,
        detail: Option<Detail>,
        query: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let detail = detail.map(Arc::new);
        if self.detail == detail && self.query == query {
            return;
        }
        let other =
            self.detail.as_ref().map(|detail| detail.id) != detail.as_ref().map(|detail| detail.id);
        let same_contents = self.detail.as_ref().map(|detail| &detail.contents)
            == detail.as_ref().map(|detail| &detail.contents);
        self.detail = detail;
        self.query = query.clone();
        if other {
            self.original = false;
        }
        if !same_contents {
            self.analysis = None;
            self.content = None;
        }
        self.loading = None;
        self.load(window, cx);
        self.compose(window, cx);
    }

    pub fn switch_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.original = !self.original;
        self.compose(window, cx);
    }

    /// Lays out the content again, in the colors of the current theme.
    pub fn recolor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.compose(window, cx);
    }

    /// Finds out about the content; what takes longer happens in the background.
    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(detail) = self.detail.clone() else {
            return;
        };
        match &detail.contents {
            Contents::Text { text, .. } if self.analysis.is_none() => {
                if text.len() <= LARGE {
                    self.analysis = Some(Analysis::new(text, detail.kind));
                    return;
                }
                let (text, kind) = (text.clone(), detail.kind);
                let analysis = cx.background_spawn(async move { Analysis::new(&text, kind) });
                self.loading = Some(cx.spawn_in(window, async move |this, cx| {
                    let analysis = analysis.await;
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.analysis = Some(analysis);
                        this.compose(window, cx);
                    });
                }));
            }
            Contents::Files(files) if self.content.is_none() && files.len() == 1 => {
                let path = files[0].clone();
                let platform = magpie(cx).platform.clone();
                let content = cx.background_spawn(async move { files::inspect(&path, &*platform) });
                self.loading = Some(cx.spawn_in(window, async move |this, cx| {
                    let content = content.await;
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.content = Some(content);
                        this.compose(window, cx);
                    });
                }));
            }
            _ => {}
        }
    }

    /// Builds what is on screen from what is known about the content.
    fn compose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.body = Body::Nothing;
        self.caption = None;
        self.views = None;
        self.coloring = None;
        #[cfg(target_os = "macos")]
        {
            self.quick_look = None;
        }
        cx.notify();
        let Some(detail) = self.detail.clone() else {
            return;
        };
        match &detail.contents {
            Contents::Text { text, .. } => self.compose_text(text, detail.kind, cx),
            Contents::Image { path, .. } => self.body = Body::Picture(path.clone()),
            Contents::Files(files) => match &files[..] {
                [path] => self.compose_file(path, window, cx),
                files => {
                    self.body = Body::Files(files.iter().map(|path| files::shared(path)).collect());
                }
            },
        }
    }

    fn compose_text(&mut self, text: &SharedString, kind: Kind, cx: &mut Context<Self>) {
        let strings = strings(cx);
        let trimmed = text.trim();
        match kind {
            Kind::Url => self.body = Body::Link(Link::new(trimmed)),
            Kind::Email => {
                let address = trimmed.trim_start_matches("mailto:").to_string();
                self.body = Body::Email(address.into());
            }
            Kind::Color => match Color::parse(trimmed) {
                Some(color) => self.body = Body::Color(color),
                None => self.body = self.plain(text.clone(), cx),
            },
            _ => {
                let Some(analysis) = &self.analysis else {
                    self.body = self.plain(text.clone(), cx);
                    return;
                };
                let original = self.original;
                match &analysis.shape {
                    Shape::Plain => self.body = self.plain(text.clone(), cx),
                    Shape::Code(language) => {
                        self.caption = Some(language_name(language));
                        self.body = self.code(text.clone(), language, cx);
                    }
                    Shape::Json(formatted) => {
                        self.caption = Some("JSON".into());
                        // Nothing to switch between when it was formatted already.
                        if formatted != trimmed {
                            self.views = Some([strings.formatted, strings.original]);
                        }
                        let text = if original {
                            text.clone()
                        } else {
                            formatted.clone().into()
                        };
                        self.body = self.code(text, "json", cx);
                    }
                    Shape::Markdown => {
                        self.caption = Some("Markdown".into());
                        self.views = Some([strings.rendered, strings.source]);
                        self.body = if original {
                            self.code(text.clone(), "md", cx)
                        } else {
                            self.markdown(text.clone(), cx)
                        };
                    }
                    Shape::Table(rows) => {
                        let columns = rows.first().map_or(0, Vec::len);
                        let counts = [grouped(rows.len()), grouped(columns)];
                        self.caption = Some(
                            fill_in(strings.rows_and_columns, &[&counts[0], &counts[1]]).into(),
                        );
                        self.views = Some([strings.table, strings.plain]);
                        self.body = if original {
                            self.plain(text.clone(), cx)
                        } else {
                            Body::Table(Table::new(rows))
                        };
                    }
                }
            }
        }
    }

    fn compose_file(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let strings = strings(cx);
        let path = files::shared(path);
        let Some(content) = &self.content else {
            return;
        };
        match content {
            Content::Missing => self.body = Body::Missing,
            Content::Locked => self.body = Body::Locked,
            Content::Picture => self.body = Body::Picture(path),
            Content::Folder { items, count } => {
                self.caption = Some(fill_in(strings.folder_items, &[&grouped(*count)]).into());
                self.body = Body::Files(items.iter().map(|path| files::shared(path)).collect());
            }
            Content::Text(text, language) => {
                let text: SharedString = text.clone().into();
                let is_markdown = matches!(language.as_str(), "md" | "markdown" | "mdx");
                if is_markdown && text.len() <= MARKDOWN_LIMIT {
                    self.caption = Some("Markdown".into());
                    self.views = Some([strings.rendered, strings.source]);
                }
                if is_markdown && self.views.is_some() && !self.original {
                    self.body = self.markdown(text, cx);
                } else if is_known(language) {
                    let language = language.clone();
                    self.caption = Some(language_name(&language));
                    self.body = self.code(text, &language, cx);
                } else {
                    self.body = self.plain(text, cx);
                }
            }
            Content::Other => {
                self.body = Body::System(path.clone());
                self.open_quick_look(path, window, cx);
            }
        }
    }

    #[cfg(target_os = "macos")]
    fn open_quick_look(&mut self, path: Arc<Path>, window: &mut Window, cx: &mut Context<Self>) {
        self.coloring = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(QUICK_LOOK_DELAY).await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.quick_look = quicklook::QuickLook::new(&path, window).map(std::rc::Rc::new);
                cx.notify();
            });
        }));
    }

    #[cfg(not(target_os = "macos"))]
    fn open_quick_look(&mut self, _: Arc<Path>, _: &mut Window, _: &mut Context<Self>) {}

    fn plain(&self, text: SharedString, cx: &mut Context<Self>) -> Body {
        let marks = occurrences(&text, &self.query, MARKS);
        let font = font(".SystemUIFont");
        Body::Text(cx.new(|_| TextView::new(text, font, px(13.), px(21.)).marked(marks)))
    }

    fn markdown(&mut self, text: SharedString, cx: &mut Context<Self>) -> Body {
        let dark = theme(cx).dark;
        let blocks = cx.background_spawn(async move { markdown::parse(&text, dark) });
        match cx
            .foreground_executor()
            .block_with_timeout(HIGHLIGHT_WAIT, blocks)
        {
            Ok(blocks) => Body::Markdown(blocks),
            Err(blocks) => {
                self.coloring = Some(cx.spawn(async move |this, cx| {
                    let blocks = blocks.await;
                    let _ = this.update(cx, |this, cx| {
                        this.body = Body::Markdown(blocks);
                        cx.notify();
                    });
                }));
                Body::Nothing
            }
        }
    }

    fn code(&mut self, text: SharedString, language: &str, cx: &mut Context<Self>) -> Body {
        let marks = occurrences(&text, &self.query, MARKS);
        let view = cx.new(|_| {
            TextView::new(text.clone(), font(MONOSPACE), px(12.), px(19.))
                .numbered()
                .marked(marks)
        });
        if text.len() <= HIGHLIGHT_LIMIT {
            let dark = theme(cx).dark;
            let language = language.to_string();
            let colors = cx.background_spawn(async move { highlight(&text, &language, dark) });
            match cx
                .foreground_executor()
                .block_with_timeout(HIGHLIGHT_WAIT, colors)
            {
                Ok(colors) => view.update(cx, |view, cx| view.set_colors(colors, cx)),
                Err(colors) => {
                    let view = view.downgrade();
                    self.coloring = Some(cx.spawn(async move |_, cx| {
                        let colors = colors.await;
                        let _ = view.update(cx, |view, cx| view.set_colors(colors, cx));
                    }));
                }
            }
        }
        Body::Code(view)
    }

    fn render_body(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = theme(cx);
        let strings = strings(cx);
        match &self.body {
            Body::Nothing => div().into_any_element(),
            Body::Missing => empty(
                Icon::FileX2,
                strings.cannot_preview,
                strings.missing_file,
                &theme,
            )
            .into_any_element(),
            Body::Locked if cfg!(target_os = "macos") => empty(
                Icon::FileLock2,
                strings.cannot_preview,
                strings.locked_file,
                &theme,
            )
            .child(div().pt(px(10.)).child(button(
                "allow-files",
                strings.go_allow,
                Tone::Plain,
                cx,
                |_, window, cx| open_permissions("Privacy_FilesAndFolders", window, cx),
            )))
            .into_any_element(),
            Body::Locked => empty(
                Icon::FileLock2,
                strings.cannot_preview,
                strings.unreadable_file,
                &theme,
            )
            .into_any_element(),
            Body::Text(view) => div()
                .size_full()
                .px(px(PADDING))
                .pt(px(12.))
                .child(view.clone())
                .into_any_element(),
            Body::Code(view) => div()
                .size_full()
                .px(px(12.))
                .pt(px(10.))
                .child(view.clone())
                .into_any_element(),
            Body::Markdown(blocks) => div()
                .id("markdown")
                .size_full()
                .overflow_y_scroll()
                .px(px(PADDING + 2.))
                .py(px(12.))
                .child(markdown::render(blocks, cx))
                .into_any_element(),
            Body::Table(table) => table.render(&theme).into_any_element(),
            Body::Picture(path) => self.render_picture(path.clone()),
            Body::Color(color) => render_color(*color, strings, &theme),
            Body::Link(link) => render_link(link, strings, &theme),
            Body::Email(address) => {
                let (name, domain) = address.split_once('@').unwrap_or((address, ""));
                centered()
                    .child(icon(Icon::Mail, 34., theme.accent))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .justify_center()
                            .text_size(px(20.))
                            .line_height(px(28.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(name.to_string())
                            .child(
                                div()
                                    .text_color(theme.secondary)
                                    .child(format!("@{domain}")),
                            ),
                    )
                    .into_any_element()
            }
            Body::Files(files) => self.render_files(files.clone(), cx),
            Body::System(path) => self.render_system(path.clone(), cx),
        }
    }

    fn render_picture(&self, path: Arc<Path>) -> AnyElement {
        let images = self.images.clone();
        container_query(move |area, window, cx| {
            let theme = theme(cx);
            let strings = strings(cx);
            let area = size(
                area.width - px(PADDING * 2.),
                area.height - px(PADDING * 2.),
            );
            let longest = f32::from(area.width.max(area.height)) * window.scale_factor();
            // In steps, so that resizing the window does not decode each time.
            let edge = (longest.max(1.) as u32).next_multiple_of(512);
            let picture =
                images.update(cx, |images, cx| images.get(Source::Picture(path), edge, cx));
            match picture {
                Loaded::Ready(picture) => centered().child(fitted(&picture, area, &theme)),
                Loaded::Pending => div(),
                Loaded::Failed => empty(
                    Icon::ImageOff,
                    strings.cannot_preview,
                    strings.missing_file,
                    &theme,
                ),
            }
        })
        .into_any_element()
    }

    /// What the system shows for a file, which is its thumbnail at first.
    fn render_system(&self, path: Arc<Path>, cx: &mut Context<Self>) -> AnyElement {
        #[cfg(target_os = "macos")]
        if let Some(quick_look) = self.quick_look.clone() {
            let covered = self.covered;
            return div()
                .size_full()
                .p(px(12.))
                .child(
                    canvas(
                        |_, _, _| {},
                        move |bounds, _, _, _| quick_look.place((!covered).then_some(bounds)),
                    )
                    .size_full(),
                )
                .into_any_element();
        }
        let theme = theme(cx);
        let edge = 512;
        let picture = self.images.update(cx, |images, cx| {
            images.get(Source::File(path.clone()), edge, cx)
        });
        let picture = match picture {
            Loaded::Ready(picture) => img(picture.image)
                .size(px(160.))
                .object_fit(ObjectFit::Contain)
                .into_any_element(),
            Loaded::Pending => div().size(px(160.)).into_any_element(),
            Loaded::Failed => icon(Icon::File, 64., theme.tertiary).into_any_element(),
        };
        centered()
            .child(picture)
            .child(
                div()
                    .max_w_full()
                    .truncate()
                    .text_size(px(14.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(files::name(&path)),
            )
            .into_any_element()
    }

    fn render_files(&self, files: Vec<Arc<Path>>, cx: &mut Context<Self>) -> AnyElement {
        if files.is_empty() {
            return empty(Icon::FolderOpen, strings(cx).folder_empty, "", &theme(cx))
                .into_any_element();
        }
        uniform_list(
            "files",
            files.len(),
            cx.processor(move |this, range: std::ops::Range<usize>, window, cx| {
                let theme = theme(cx);
                let edge = (20. * window.scale_factor()) as u32;
                files[range]
                    .iter()
                    .map(|path| {
                        let picture = this.images.update(cx, |images, cx| {
                            images.get(Source::File(path.clone()), edge, cx)
                        });
                        let mark = match picture {
                            Loaded::Ready(picture) => img(picture.image)
                                .size(px(20.))
                                .object_fit(ObjectFit::Contain)
                                .into_any_element(),
                            _ => div().size(px(20.)).into_any_element(),
                        };
                        let target = path.clone();
                        keeps_focus(
                            div().id(SharedString::from(path.to_string_lossy().into_owned())),
                        )
                        .w_full()
                        .h(px(30.))
                        .px(px(8.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .rounded(px(6.))
                        .text_size(px(13.))
                        .hover(|this| this.bg(theme.hover))
                        .child(mark)
                        .child(div().flex_1().min_w_0().truncate().child(files::name(path)))
                        .on_click(move |event, _, cx| {
                            if event.click_count() == 2 {
                                cx.reveal_path(&target);
                            }
                        })
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .size_full()
        .px(px(8.))
        .py(px(8.))
        .into_any_element()
    }

    fn render_header(&self, cx: &mut Context<Self>) -> Option<Div> {
        if self.caption.is_none() && self.views.is_none() {
            return None;
        }
        let theme = theme(cx);
        let this = cx.entity();
        Some(
            div()
                .h(px(40.))
                .flex_none()
                .pl(px(PADDING))
                .pr(px(10.))
                .flex()
                .items_center()
                .justify_between()
                .border_b_1()
                .border_color(theme.border)
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.secondary)
                        .children(self.caption.clone()),
                )
                .children(self.views.map(|[laid_out, original]| {
                    segments(
                        "views",
                        [(false, laid_out.into()), (true, original.into())],
                        self.original,
                        cx,
                        move |original, window, cx| {
                            this.update(cx, |this, cx| {
                                if this.original != original {
                                    this.switch_view(window, cx);
                                }
                            });
                        },
                    )
                })),
        )
    }

    fn render_facts(&self, detail: &Detail, cx: &mut Context<Self>) -> Div {
        let theme = theme(cx);
        let strings = strings(cx);
        let language = magpie(cx).settings.language;
        let facts = facts(detail, self.analysis.as_ref(), strings, language);
        let source = detail.app.clone().map(|app| self.render_source(app, cx));
        let source = source.map(|source| fact(strings.info_source, source, &theme));
        let path = match &detail.contents {
            Contents::Files(files) if files.len() == 1 => Some(files::short_path(&files[0])),
            _ => None,
        };
        div()
            .flex_none()
            .px(px(PADDING))
            .py(px(9.))
            .border_t_1()
            .border_color(theme.border)
            .children(path.map(|path| fact(strings.info_path, path, &theme).w_full()))
            .child(
                div()
                    .grid()
                    .grid_cols(2)
                    .gap_x(px(24.))
                    .children(source)
                    .children(
                        facts
                            .into_iter()
                            .map(|(name, value)| fact(name, value, &theme)),
                    ),
            )
    }

    fn render_source(&self, app: SourceApp, cx: &mut Context<Self>) -> Div {
        let picture = self
            .images
            .update(cx, |images, cx| images.get(Source::App(app.id), 32, cx));
        div()
            .flex()
            .min_w_0()
            .items_center()
            .gap(px(5.))
            .children(match picture {
                Loaded::Ready(picture) => Some(img(picture.image).size(px(15.)).flex_none()),
                _ => None,
            })
            .child(div().min_w_0().truncate().child(app.name))
    }
}

impl Render for Preview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(detail) = self.detail.clone() else {
            let hint = strings(cx).select_entry;
            return empty(Icon::MousePointerClick, hint, "", &theme(cx));
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .children(self.render_header(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(self.render_body(cx)),
            )
            .child(self.render_facts(&detail, cx))
    }
}

fn centered() -> Div {
    div()
        .size_full()
        .p(px(PADDING))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(14.))
        .text_center()
}

fn fact(name: &'static str, value: impl IntoElement, theme: &Theme) -> Div {
    div()
        .h(px(24.))
        .min_w_0()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.))
        .text_size(px(12.))
        .child(div().flex_none().text_color(theme.tertiary).child(name))
        .child(div().min_w_0().truncate().child(value))
}

/// The picture as large as it fits, but not larger than it is.
fn fitted(picture: &Picture, area: Size<Pixels>, theme: &Theme) -> Div {
    let pixels = picture.image.size(0);
    let (width, height) = (pixels.width.0 as f32, pixels.height.0 as f32);
    let scale = (area.width / px(width))
        .min(area.height / px(height))
        .min(1.);
    let shown = size(px(width * scale), px(height * scale));
    let squares = theme.key;
    div()
        .relative()
        .w(shown.width)
        .h(shown.height)
        .when(picture.transparent, |this| {
            this.child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| paint_squares(bounds, squares, window),
                )
                .absolute()
                .size_full(),
            )
        })
        .child(
            img(picture.image.clone())
                .id("picture")
                .absolute()
                .size_full()
                .when(!picture.transparent, |this| this.rounded(px(6.))),
        )
}

/// The squares that stand for transparency.
fn paint_squares(bounds: gpui::Bounds<Pixels>, color: gpui::Hsla, window: &mut Window) {
    const EDGE: f32 = 10.;
    let columns = (bounds.size.width / px(EDGE)).ceil() as usize;
    let rows = (bounds.size.height / px(EDGE)).ceil() as usize;
    for row in 0..rows {
        for column in (row % 2..columns).step_by(2) {
            let origin =
                bounds.origin + gpui::point(px(column as f32 * EDGE), px(row as f32 * EDGE));
            let square = gpui::Bounds::new(origin, size(px(EDGE), px(EDGE)));
            window.paint_quad(fill(square.intersect(&bounds), color));
        }
    }
}

/// A line that puts `value` on the clipboard when it is clicked.
fn copyable(
    id: SharedString,
    name: SharedString,
    value: SharedString,
    theme: &Theme,
) -> impl IntoElement {
    let text = value.clone();
    keeps_focus(div().id(id))
        .group("line")
        .w_full()
        .min_h(px(30.))
        .px(px(10.))
        .py(px(5.))
        .flex()
        .items_center()
        .gap(px(12.))
        .rounded(px(6.))
        .text_size(px(12.))
        .hover(|this| this.bg(theme.hover))
        .child(
            div()
                .w(px(76.))
                .flex_none()
                .truncate()
                .text_left()
                .text_color(theme.tertiary)
                .child(name),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_left()
                .font_family(MONOSPACE)
                .child(value),
        )
        .child(
            div()
                .invisible()
                .group_hover("line", |this| this.visible())
                .child(icon(Icon::Copy, 12., theme.secondary)),
        )
        .on_click(move |_, _, cx| {
            let contents = Contents::Text {
                text: text.clone(),
                html: None,
                rtf: None,
            };
            if let Err(error) = write_clipboard(&contents, cx) {
                log::error!("cannot copy: {error:#}");
                cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
            }
        })
}

fn render_color(color: Color, strings: &'static Strings, theme: &Theme) -> AnyElement {
    let squares = theme.key;
    let swatch = div()
        .relative()
        .w_full()
        .flex_1()
        .min_h(px(60.))
        .rounded(px(12.))
        .overflow_hidden()
        .when(color.alpha < 1., |this| {
            this.child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| paint_squares(bounds, squares, window),
                )
                .absolute()
                .size_full(),
            )
        })
        .child(
            div()
                .absolute()
                .size_full()
                .rounded(px(12.))
                .border_1()
                .border_color(theme.border)
                .bg(gpui::Hsla::from(color)),
        );
    let contrast = format!(
        "{} {:.1} · {} {:.1}",
        strings.on_white,
        color.contrast_with_white(),
        strings.on_black,
        color.contrast_with_black()
    );
    div()
        .size_full()
        .p(px(PADDING))
        .flex()
        .flex_col()
        .gap(px(12.))
        .child(swatch)
        .child(
            div().flex().flex_none().gap(px(4.)).children(
                color
                    .shades()
                    .into_iter()
                    .enumerate()
                    .map(|(index, shade)| {
                        let hex = SharedString::from(shade.to_hex());
                        keeps_focus(div().id(("shade", index)))
                            .flex_1()
                            .h(px(26.))
                            .rounded(px(5.))
                            .bg(gpui::Hsla::from(shade))
                            .hover(|this| this.opacity(0.8))
                            .on_click(move |_, _, cx| {
                                let contents = Contents::Text {
                                    text: hex.clone(),
                                    html: None,
                                    rtf: None,
                                };
                                if let Err(error) = write_clipboard(&contents, cx) {
                                    log::error!("cannot copy: {error:#}");
                                }
                            })
                    }),
            ),
        )
        .child(
            div()
                .flex_none()
                .children(
                    color.notations().map(|(name, value)| {
                        copyable(name.into(), name.into(), value.into(), theme)
                    }),
                )
                .child(
                    div()
                        .px(px(10.))
                        .py(px(5.))
                        .flex()
                        .gap(px(12.))
                        .text_size(px(12.))
                        .child(
                            div()
                                .w(px(76.))
                                .text_color(theme.tertiary)
                                .child(strings.contrast),
                        )
                        .child(contrast),
                ),
        )
        .into_any_element()
}

fn render_link(link: &Link, strings: &'static Strings, theme: &Theme) -> AnyElement {
    let heading = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(
            div()
                .flex()
                .flex_wrap()
                .text_size(px(20.))
                .line_height(px(28.))
                .child(div().text_color(theme.tertiary).child(link.scheme.clone()))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(link.host.clone()),
                ),
        )
        .when(!link.path.is_empty(), |this| {
            this.child(
                div()
                    .text_size(px(14.))
                    .line_height(px(21.))
                    .text_color(theme.secondary)
                    .child(link.path.clone()),
            )
        });
    let code = link.code.as_ref().map(|code| {
        let (width, modules) = (code.width, code.modules.clone());
        // Dark on white whatever the theme, or phones do not read it.
        div()
            .flex_none()
            .p(px(8.))
            .rounded(px(8.))
            .bg(gpui::white())
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| {
                        let edge = bounds.size.width / width as f32;
                        for (index, _) in modules.iter().enumerate().filter(|(_, dark)| **dark) {
                            let (row, column) = (index / width, index % width);
                            let origin = bounds.origin
                                + gpui::point(edge * column as f32, edge * row as f32);
                            // A hair larger, so that no gaps show between them.
                            let module = size(edge + px(0.3), edge + px(0.3));
                            window
                                .paint_quad(fill(gpui::Bounds::new(origin, module), gpui::black()));
                        }
                    },
                )
                .size(px(108.)),
            )
    });
    div()
        .id("link")
        .size_full()
        .overflow_y_scroll()
        .p(px(PADDING + 2.))
        .flex()
        .flex_col()
        .gap(px(16.))
        .child(
            div()
                .flex()
                .items_start()
                .gap(px(20.))
                .child(heading)
                .children(code),
        )
        .when(!link.query.is_empty(), |this| {
            this.child(
                div()
                    .flex_none()
                    .child(
                        div()
                            .pb(px(4.))
                            .text_size(px(11.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.tertiary)
                            .child(strings.query_parameters),
                    )
                    .child(
                        div()
                            .mx(px(-10.))
                            .children(link.query.iter().enumerate().map(
                                |(index, (name, value))| {
                                    copyable(
                                        format!("query-{index}").into(),
                                        name.clone(),
                                        value.clone(),
                                        theme,
                                    )
                                },
                            )),
                    ),
            )
        })
        .into_any_element()
}

impl Table {
    fn new(rows: &[Vec<String>]) -> Self {
        let columns = rows.first().map_or(0, Vec::len);
        let mut widths = vec![0usize; columns];
        for row in rows.iter().take(1000) {
            for (width, cell) in widths.iter_mut().zip(row) {
                // Characters outside Latin take about twice the room.
                let length = cell
                    .chars()
                    .map(|character| if character.is_ascii() { 1 } else { 2 })
                    .sum();
                *width = (*width).max(length);
            }
        }
        Self {
            rows: rows
                .iter()
                .map(|row| {
                    row.iter()
                        .map(|cell| cell.replace('\n', " ").into())
                        .collect()
                })
                .collect(),
            widths: widths
                .into_iter()
                .map(|length| px((length as f32 * 7.2 + 24.).clamp(56., 300.)))
                .collect(),
            scroll: UniformListScrollHandle::new(),
        }
    }

    fn render(&self, theme: &Theme) -> impl IntoElement + use<> {
        let theme = *theme;
        let rows = self.rows.clone();
        let widths = self.widths.clone();
        let width: Pixels = widths
            .iter()
            .copied()
            .fold(px(0.), |sum, width| sum + width);
        let handle = self.scroll.0.borrow().base_handle.clone();
        div()
            .relative()
            .size_full()
            .child(
                div().id("table").size_full().overflow_x_scroll().child(
                    uniform_list("rows", rows.len(), move |range, _, _| {
                        range
                            .map(|index| {
                                div()
                                    .h(px(28.))
                                    .flex()
                                    .border_b_1()
                                    .border_color(theme.border)
                                    .text_size(px(12.))
                                    .when(index == 0, |this| {
                                        this.bg(theme.raised).font_weight(FontWeight::MEDIUM)
                                    })
                                    .children(rows[index].iter().zip(&widths).map(
                                        |(cell, width)| {
                                            div()
                                                .w(*width)
                                                .flex_none()
                                                .px(px(12.))
                                                .py(px(5.))
                                                .truncate()
                                                .child(cell.clone())
                                        },
                                    ))
                            })
                            .collect()
                    })
                    .track_scroll(&self.scroll)
                    .h_full()
                    .min_w_full()
                    .w(width),
                ),
            )
            .child(scroll_thumb(&handle, &theme))
    }
}

fn facts(
    detail: &Detail,
    analysis: Option<&Analysis>,
    strings: &'static Strings,
    language: Language,
) -> Vec<(&'static str, SharedString)> {
    let mut facts: Vec<(&'static str, SharedString)> =
        vec![(strings.info_kind, strings.kind(detail.kind).into())];
    match &detail.contents {
        Contents::Text { html, rtf, .. } => {
            if let Some(analysis) = analysis {
                facts.push((strings.info_characters, grouped(analysis.characters)));
                if detail.kind == Kind::Text {
                    facts.push((strings.info_words, grouped(analysis.words)));
                }
                if analysis.lines > 1 {
                    facts.push((strings.info_lines, grouped(analysis.lines)));
                }
            }
            if html.is_some() || rtf.is_some() {
                facts.push((strings.info_format, strings.rich_text.into()));
            }
        }
        Contents::Image {
            path,
            width,
            height,
        } => {
            facts.push((
                strings.info_dimensions,
                format!("{width} × {height}").into(),
            ));
            facts.push((strings.info_bytes, byte_size(detail.bytes)));
            if let Some(extension) = path.extension() {
                let format = extension.to_string_lossy().to_uppercase();
                facts.push((strings.info_format, format.into()));
            }
        }
        Contents::Files(files) => {
            if files.len() > 1 {
                facts.push((strings.info_files, grouped(files.len())));
            }
            if detail.bytes > 0 {
                facts.push((strings.info_bytes, byte_size(detail.bytes)));
            }
        }
    }
    let now = Local::now();
    if detail.copies > 1 {
        facts.push((strings.info_copies, grouped(detail.copies as usize)));
        facts.push((
            strings.info_last,
            moment(detail.used, now, strings, language),
        ));
        facts.push((
            strings.info_first,
            moment(detail.created, now, strings, language),
        ));
    } else {
        facts.push((
            strings.info_copied,
            moment(detail.created, now, strings, language),
        ));
    }
    facts
}

/// The day as a heading: today, yesterday, or its date.
pub fn day_name(
    day: chrono::NaiveDate,
    today: chrono::NaiveDate,
    strings: &'static Strings,
    language: Language,
) -> SharedString {
    if day == today {
        return strings.today.into();
    }
    if Some(day) == today.checked_sub_days(Days::new(1)) {
        return strings.yesterday.into();
    }
    let other_year = day.year() != today.year();
    match language {
        Language::Chinese => {
            let weekdays = ["一", "二", "三", "四", "五", "六", "日"];
            let weekday = weekdays[day.weekday().num_days_from_monday() as usize];
            let year = if other_year {
                format!("{}年", day.year())
            } else {
                String::new()
            };
            format!("{year}{}月{}日 周{weekday}", day.month(), day.day()).into()
        }
        Language::English if other_year => day.format("%A, %B %-d, %Y").to_string().into(),
        Language::English => day.format("%A, %B %-d").to_string().into(),
    }
}

fn moment(
    time: DateTime<Local>,
    now: DateTime<Local>,
    strings: &'static Strings,
    language: Language,
) -> SharedString {
    let clock = time.format("%H:%M");
    let (day, today) = (time.date_naive(), now.date_naive());
    if day == today || Some(day) == today.checked_sub_days(Days::new(1)) {
        format!("{} {clock}", day_name(day, today, strings, language)).into()
    } else {
        format!("{} {clock}", time.format("%Y-%m-%d")).into()
    }
}

pub fn grouped(number: usize) -> SharedString {
    let digits = number.to_string();
    let mut text = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text.into()
}

fn byte_size(bytes: u64) -> SharedString {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B").into();
    }
    let mut size = bytes as f64 / 1024.;
    let mut unit = 0;
    while size >= 1024. && unit + 1 < UNITS.len() {
        size /= 1024.;
        unit += 1;
    }
    format!("{size:.1} {}", UNITS[unit]).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_easy_to_read() {
        assert_eq!(grouped(7), "7");
        assert_eq!(grouped(1_234_567), "1,234,567");
        assert_eq!(byte_size(512), "512 B");
        assert_eq!(byte_size(1536), "1.5 KB");
        assert_eq!(byte_size(3 * 1024 * 1024 * 1024), "3.0 GB");
    }

    #[test]
    fn days_are_named_from_today() {
        let day = |text: &str| text.parse::<chrono::NaiveDate>().unwrap();
        let name = |other: &str, language: Language| {
            day_name(day(other), day("2026-03-01"), language.strings(), language)
        };
        assert_eq!(name("2026-03-01", Language::Chinese), "今天");
        assert_eq!(name("2026-02-28", Language::English), "Yesterday");
        assert_eq!(name("2026-02-20", Language::Chinese), "2月20日 周五");
        assert_eq!(name("2025-12-31", Language::Chinese), "2025年12月31日 周三");
        assert_eq!(name("2026-02-20", Language::English), "Friday, February 20");
    }

    #[test]
    fn texts_are_shown_as_what_they_are() {
        let shape = |text: &str| Analysis::new(text, classify::classify(text)).shape;
        assert!(matches!(shape(r#"{"a":1}"#), Shape::Json(text) if text == "{\n  \"a\": 1\n}"));
        assert!(matches!(shape("# Title\n\ntext"), Shape::Markdown));
        assert!(matches!(shape("a\tb\n1\t2"), Shape::Table(rows) if rows.len() == 2));
        assert!(matches!(
            shape("fn main() {\n    run();\n}"),
            Shape::Code("rust")
        ));
        assert!(matches!(shape("words"), Shape::Plain));
    }
}

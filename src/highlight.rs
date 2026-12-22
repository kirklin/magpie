//! Colors for code entries, with the token colors of the GitHub themes.

use std::ops::Range;
use std::str::FromStr;
use std::sync::LazyLock;

use gpui::{Hsla, SharedString, rgb};
use syntect::easy::HighlightLines;
use syntect::highlighting::{
    Color, ScopeSelectors, StyleModifier, Theme, ThemeItem, ThemeSettings,
};
use syntect::parsing::{SyntaxReference, SyntaxSet};

static SYNTAXES: LazyLock<SyntaxSet> = LazyLock::new(two_face::syntax::extra_newlines);

const GITHUB: &[(&str, u32, u32)] = &[
    (
        "comment, punctuation.definition.comment",
        0x6a737d,
        0x8b949e,
    ),
    (
        "constant, entity.name.constant, variable.language",
        0x005cc5,
        0x79b8ff,
    ),
    ("entity, entity.name", 0x6f42c1, 0xb392f0),
    ("entity.name.tag", 0x22863a, 0x85e89d),
    ("keyword, storage, storage.type", 0xd73a49, 0xf97583),
    ("string, punctuation.definition.string", 0x032f62, 0x9ecbff),
    ("support, meta.property-name", 0x005cc5, 0x79b8ff),
    ("variable", 0xe36209, 0xffab70),
    (
        "variable.other, variable.parameter.function",
        0x24292e,
        0xe1e4e8,
    ),
];

fn github(dark: bool) -> Theme {
    let color = |value: u32| Color {
        r: (value >> 16) as u8,
        g: (value >> 8) as u8,
        b: value as u8,
        a: 0xff,
    };
    Theme {
        settings: ThemeSettings {
            foreground: Some(color(if dark { 0xe1e4e8 } else { 0x24292e })),
            ..ThemeSettings::default()
        },
        scopes: GITHUB
            .iter()
            .map(|(scopes, light, dark_color)| ThemeItem {
                scope: ScopeSelectors::from_str(scopes).expect("the scopes parse"),
                style: StyleModifier {
                    foreground: Some(color(if dark { *dark_color } else { *light })),
                    background: None,
                    font_style: None,
                },
            })
            .collect(),
        ..Theme::default()
    }
}

static LIGHT: LazyLock<Theme> = LazyLock::new(|| github(false));
static DARK: LazyLock<Theme> = LazyLock::new(|| github(true));

fn syntax(language: &str) -> Option<&'static SyntaxReference> {
    SYNTAXES.find_syntax_by_token(language)
}

/// Whether there are colors for a language, given by its name or the
/// extension of its files.
pub fn is_known(language: &str) -> bool {
    syntax(language).is_some_and(|syntax| syntax.name != "Plain Text")
}

/// The extension files in the language usually have.
pub fn file_extension(language: &str) -> Option<&'static str> {
    syntax(language)?
        .file_extensions
        .first()
        .map(String::as_str)
}

/// How the language is called.
pub fn language_name(language: &str) -> SharedString {
    match language {
        "sh" | "bash" | "zsh" => "Shell".into(),
        "html" => "HTML".into(),
        language => match syntax(language) {
            Some(syntax) => syntax.name.clone().into(),
            None => language.to_string().into(),
        },
    }
}

/// Colored spans over the bytes of `code`, in order.
pub fn highlight(code: &str, language: &str, dark: bool) -> Vec<(Range<usize>, Hsla)> {
    let Some(syntax) = syntax(language) else {
        return Vec::new();
    };
    let mut lines = HighlightLines::new(syntax, if dark { &DARK } else { &LIGHT });
    let mut spans = Vec::new();
    let mut offset = 0;
    for line in code.split_inclusive('\n') {
        let Ok(tokens) = lines.highlight_line(line, &SYNTAXES) else {
            break;
        };
        for (style, text) in tokens {
            let Color { r, g, b, .. } = style.foreground;
            let color = rgb(u32::from_be_bytes([0, r, g, b])).into();
            spans.push((offset..offset + text.len(), color));
            offset += text.len();
        }
    }
    spans
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spans_cover_the_code_without_gaps() {
        let code = "fn main() {\n    let 名字 = \"喜鹊\";\n}\n";
        let spans = highlight(code, "rust", true);
        assert_eq!(spans.first().unwrap().0.start, 0);
        assert_eq!(spans.last().unwrap().0.end, code.len());
        assert!(
            spans
                .windows(2)
                .all(|pair| pair[0].0.end == pair[1].0.start)
        );
    }

    #[test]
    fn every_recognized_language_has_colors() {
        for language in crate::classify::languages() {
            assert!(is_known(language), "{language}");
        }
        assert!(!is_known("txt") && !is_known("nothing"));
    }
}

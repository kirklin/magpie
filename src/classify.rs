//! What a copied text is: a link, an address, a color, code in some language,
//! or a table or Markdown the preview can lay out.

use std::sync::LazyLock;

use regex::{Regex, RegexSet};

use crate::color::Color;
use crate::store::Kind;

static URL: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)^(https?|ftp)://[^\s/$.?#][^\s]*$"));
static EMAIL: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"^(mailto:)?[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}$")
});

/// Longer texts are judged by their beginning.
const SAMPLE: usize = 16 * 1024;

fn pattern(pattern: &str) -> Regex {
    Regex::new(pattern).expect("the pattern is valid")
}

pub fn classify(text: &str) -> Kind {
    let trimmed = text.trim();
    if URL.is_match(trimmed) {
        Kind::Url
    } else if EMAIL.is_match(trimmed) {
        Kind::Email
    } else if Color::parse(trimmed).is_some() {
        Kind::Color
    } else if language(trimmed).is_some() && markdown_score(trimmed) < 4 {
        Kind::Code
    } else {
        Kind::Text
    }
}

/// A sign of a language: `weight` 4 settles it even for a single line, 2 needs
/// a second sign or the shape of code.
struct Sign {
    language: &'static str,
    weight: u32,
    pattern: &'static str,
}

const fn sign(language: &'static str, weight: u32, pattern: &'static str) -> Sign {
    Sign {
        language,
        weight,
        pattern,
    }
}

const SIGNS: &[Sign] = &[
    sign(
        "rust",
        4,
        r"(?m)^\s*(pub(\([a-z]+\))? )?((async|const|unsafe) )*fn \w+(<[^>]*>)?\(",
    ),
    sign("rust", 3, r"(?m)^\s*(pub )?(struct|enum|trait|impl)\b.*\{$"),
    sign(
        "rust",
        2,
        r"\blet mut \w+|::<\w|\bmatch \w+ \{|=> \{|&(mut )?self\b",
    ),
    sign(
        "rust",
        4,
        r"(?m)^\s*#!?\[(derive|cfg|allow|test)|^use (std|crate|super)::",
    ),
    sign("go", 4, r"(?m)^package \w+$"),
    sign("go", 3, r"(?m)^func (\(\w+ \*?\w+\) )?\w+\("),
    sign("go", 2, r"\w+ := |\bif err != nil\b"),
    sign("python", 3, r"(?m)^\s*(async )?def \w+\(.*\).*:\s*$"),
    sign("python", 2, r"(?m)^\s*(from [\w.]+ )?import [\w., ]+$"),
    sign(
        "python",
        2,
        r"(?m)^\s*(if|elif|for|while|with|try|except|class) ?.*:\s*$",
    ),
    sign(
        "python",
        2,
        r#"\bself\.\w|if __name__ ==|(?m)^\s*print\(.*\)$"#,
    ),
    sign(
        "typescript",
        4,
        r"(?m)^\s*(export )?(interface \w+.*\{|type \w+(<.*>)? = )",
    ),
    sign(
        "typescript",
        3,
        r"\b(const|let|function) \w+.*: (string|number|boolean|void|unknown|any|Promise<)",
    ),
    sign(
        "typescript",
        2,
        r"\w+\??: (string|number|boolean)(\[\])?[,;)]",
    ),
    sign(
        "javascript",
        4,
        r"(?m)^\s*(const (\w+|\{[^}]*\}|\[[^\]]*\]) = .+[;)}\]]|(let|var) (\w+|\{[^}]*\}|\[[^\]]*\]) = .+;)$",
    ),
    // Without the semicolon it may just as well be Swift.
    sign(
        "javascript",
        2,
        r"(?m)^\s*(let|var) (\w+|\{[^}]*\}|\[[^\]]*\]) = .+[)}\]]$",
    ),
    sign(
        "javascript",
        3,
        r#"(?m)^\s*(import .+ from|export (default|const|function|class)|import) ["'{\w]"#,
    ),
    sign(
        "javascript",
        3,
        r"(?m)^\s*(async )?function\*? \w*\(.*\) \{",
    ),
    sign(
        "javascript",
        2,
        r"=> [{(\w]|console\.(log|error|warn)\(|\brequire\(|document\.|===|\bawait \w",
    ),
    sign(
        "java",
        4,
        r"(?m)^\s*(public|private|protected) (static )?(final )?(class|interface|enum|void|[A-Z]\w*(<.*>)?|int|boolean) \w+",
    ),
    sign(
        "java",
        2,
        r"System\.out\.print|@Override\b|(?m)^import (java|org|com)\.",
    ),
    sign("cs", 4, r"(?m)^\s*using System|^\s*namespace [\w.]+\s*[;{]"),
    sign("cpp", 4, r#"(?m)^\s*#include\s*[<"]"#),
    sign("cpp", 3, r"\bstd::\w+|(?m)^\s*template\s*<"),
    sign(
        "c",
        3,
        r"(?m)^\s*#(define|ifdef|ifndef|endif)\b|\bint main\(",
    ),
    sign("php", 4, r"<\?php|\$this->\w"),
    sign(
        "ruby",
        3,
        r"(?m)^\s*(def \w+[?!]?(\(.*\))?|module [A-Z]\w*|require ['\x22].*)$",
    ),
    sign("ruby", 2, r"(?m)^\s*end$|\bdo \|\w+\|"),
    sign(
        "swift",
        3,
        r"(?m)^\s*(import (SwiftUI|UIKit|Foundation|AppKit)|@State|@main)\b|\bguard let\b",
    ),
    sign(
        "swift",
        3,
        r"(?m)^\s*((public|private|static|override) )*func \w+\(.*\)( -> .+)? \{",
    ),
    sign("swift", 2, r"\bfunc \w+.*\) (async )?(throws )?-> \w"),
    sign(
        "kotlin",
        3,
        r"(?m)^\s*((override|private|suspend) )*fun \w+\(.*\).*[={]$|^\s*data class \w+",
    ),
    sign("sh", 4, r"(?m)^#!.*\b(ba|z)?sh$"),
    sign(
        "sh",
        4,
        r"^(\$ )?(sudo |npx |pnpx )?(git (add|bisect|branch|checkout|cherry-pick|clone|commit|config|diff|fetch|init|log|merge|pull|push|rebase|remote|reset|restore|revert|show|stash|status|switch|tag|worktree)|(npm|pnpm|yarn|bun|cargo|brew|pip3?|uv|docker|kubectl|helm|apt|apt-get|dnf|pacman|systemctl|go|rustup|gh) (-|add|apply|build|check|compose|create|delete|exec|get|i\b|init|install|login|logs|pr|ps|publish|pull|push|remove|restart|run|start|status|stop|sync|test|tree|uninstall|up|update|upgrade)|(curl|wget) (-|https?://)|(ssh|scp) (-|\w+@)|(chmod|chown) [-+\w:]+ |mkdir -|rm -|cp -|tar -|ls -|export \w+=|source [.~/]|cd [.~/])",
    ),
    sign(
        "sh",
        2,
        r"(?m)^\s*(fi|done|esac)$|\$\{?\w+\}?.*\|\s*(grep|awk|sed|xargs)|\becho [\x22$]",
    ),
    sign(
        "sql",
        4,
        r"(?s)^\s*(SELECT\s.+\sFROM\s|INSERT\s+INTO\s|UPDATE\s+\S+\s+SET\s|DELETE\s+FROM\s|CREATE\s+(OR\s|UNIQUE\s|TEMP\s)?.*(TABLE|INDEX|VIEW)\s|ALTER\s+TABLE\s|WITH\s+\w+\s+AS\s*\()",
    ),
    // In lower case it takes more to tell a query from an English sentence.
    sign(
        "sql",
        4,
        r"(?is)^\s*(select\s+(\*|[\w.]+(,\s*[\w.]+)+)\s+from\s+[\w.]+|select\s.+\sfrom\s+[\w.]+(\s+\w+)?\s+(where|join|left|inner|order|group|limit)\s|insert\s+into\s+\S+\s*\(|update\s+[\w.]+\s+set\s+[\w.]+\s*=|delete\s+from\s+[\w.]+\s+where\s|create\s+table\s+(if\s+not\s+exists\s+)?[\w.]+\s*\()",
    ),
    sign("html", 4, r"(?i)^\s*(<!doctype html|<html|<\?xml|<svg)\b"),
    sign(
        "html",
        4,
        r"(?is)^\s*<([a-z][\w-]*)(\s[^>]*)?>.*</[a-z][\w-]*>\s*$",
    ),
    sign(
        "css",
        4,
        r"(?m)^\s*([.#@:]?[\w-]+[\w\s.#:>,()\[\]=\x22'-]*)\{\s*$(?s:.*?)^\s*[\w-]+:\s*[^;{]+;\s*$",
    ),
    sign("diff", 4, r"(?m)^(diff --git |@@ -\d+(,\d+)? \+\d+)"),
    sign(
        "dockerfile",
        4,
        r"(?m)^FROM [\w./:-]+( AS \w+)?$(?s:.*)^(RUN|COPY|CMD|ENTRYPOINT|WORKDIR) ",
    ),
    sign(
        "toml",
        4,
        r#"(?m)^\[{1,2}[\w.-]+\]{1,2}$(?s:\s*)^[\w-]+ = ["\[\d{tf]"#,
    ),
    sign("lua", 3, r"(?m)^\s*local (function )?\w+|\bthen$"),
];

static SIGN_SET: LazyLock<RegexSet> = LazyLock::new(|| {
    RegexSet::new(SIGNS.iter().map(|sign| sign.pattern)).expect("the patterns are valid")
});

static YAML: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^(\s*(- )?[\w./-]+:( .*)?|\s*- .+|\s*#.*|---|\s*)$"));

/// Every language [`language`] can answer with.
#[cfg(test)]
pub fn languages() -> impl Iterator<Item = &'static str> {
    SIGNS
        .iter()
        .map(|sign| sign.language)
        .chain(["json", "yaml"])
}

fn sample(text: &str) -> &str {
    &text[..text.floor_char_boundary(SAMPLE)]
}

/// The language `text` is code in, as syntect names it, or `None` for prose.
pub fn language(text: &str) -> Option<&'static str> {
    let whole = text.trim();
    if is_json(whole) {
        return Some("json");
    }
    let text = sample(whole);
    let mut scores: Vec<(&str, u32)> = Vec::new();
    for index in &SIGN_SET.matches(text) {
        let sign = &SIGNS[index];
        match scores
            .iter_mut()
            .find(|(language, _)| *language == sign.language)
        {
            Some((_, score)) => *score += sign.weight,
            None => scores.push((sign.language, sign.weight)),
        }
    }
    // TypeScript is also JavaScript, and C++ also C.
    for (general, special) in [("javascript", "typescript"), ("c", "cpp")] {
        let extra = scores.iter().find(|(language, _)| *language == general);
        if let Some(extra) = extra.map(|(_, score)| *score)
            && let Some((_, score)) = scores.iter_mut().find(|(language, _)| *language == special)
        {
            *score += extra;
        }
    }
    let best = scores.into_iter().rev().max_by_key(|(_, score)| *score);
    match best {
        Some((language, score)) if score >= 4 || (score >= 2 && has_shape_of_code(text)) => {
            Some(language)
        }
        _ if is_yaml(text) => Some("yaml"),
        _ => None,
    }
}

/// Whether most lines end or begin the way code does and prose does not.
fn has_shape_of_code(text: &str) -> bool {
    let lines: Vec<&str> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    if lines.len() < 2 {
        return false;
    }
    let shaped = lines
        .iter()
        .filter(|line| {
            line.starts_with([' ', '\t'])
                || line
                    .trim_end()
                    .ends_with([';', '{', '}', '(', ')', ',', ':', '[', ']', '>'])
        })
        .count();
    shaped * 2 >= lines.len()
}

pub fn is_json(text: &str) -> bool {
    const LIMIT: usize = 4 * 1024 * 1024;
    let bracketed = (text.starts_with('{') && text.ends_with('}'))
        || (text.starts_with('[') && text.ends_with(']'));
    // `[1]` and `{}` are more likely a footnote and an idle thought.
    bracketed
        && text.len() > 4
        && text.len() <= LIMIT
        && text.contains([':', ',', '{'])
        && serde_json::from_str::<serde::de::IgnoredAny>(text).is_ok()
}

fn is_yaml(text: &str) -> bool {
    let lines: Vec<&str> = text.lines().collect();
    let keys = lines
        .iter()
        .filter(|line| {
            line.trim_start()
                .trim_start_matches("- ")
                .split_once(": ")
                .is_some_and(|(key, _)| !key.contains(' '))
                || line.trim_end().ends_with(':')
        })
        .count();
    lines.len() >= 3
        && keys * 2 >= lines.len()
        && lines
            .iter()
            .any(|line| line.starts_with("  ") || line.starts_with("- "))
        && lines.iter().all(|line| YAML.is_match(line))
}

static MARKDOWN: LazyLock<Vec<(u32, Regex)>> = LazyLock::new(|| {
    [
        (2, r"(?m)^#{1,6} \S"),
        (2, r"(?m)^```"),
        (2, r"(?m)^\|.*\|\s*$\n^\|[\s:|-]+\|\s*$"),
        (2, r"!?\[[^\]\n]+\]\([^)\s]+\)"),
        (1, r"(?m)^\s*[-*+] (\[[ x]\] )?\S.*\n\s*[-*+] \S"),
        (1, r"(?m)^\s*1\. \S.*\n\s*2\. \S"),
        (1, r"\*\*[^*\s][^*\n]*\*\*"),
        (1, r"`[^`\n]+`"),
        (1, r"(?m)^> \S"),
    ]
    .into_iter()
    .map(|(weight, text)| (weight, pattern(text)))
    .collect()
});

pub fn is_markdown(text: &str) -> bool {
    markdown_score(text) >= 2
}

/// A document about code has more marks than the comments of a script.
fn markdown_score(text: &str) -> u32 {
    let text = sample(text);
    MARKDOWN
        .iter()
        .filter(|(_, pattern)| pattern.is_match(text))
        .map(|(weight, _)| weight)
        .sum()
}

/// The cells of `text` when every line has the same number of columns, the way
/// spreadsheets copy a selection (tabs) and CSV files are written (commas).
pub fn table(text: &str) -> Option<Vec<Vec<String>>> {
    const LIMIT: usize = 2 * 1024 * 1024;
    if text.len() > LIMIT {
        return None;
    }
    let (separator, least_rows) = if text.contains('\t') {
        ('\t', 2)
    } else {
        (',', 3)
    };
    let rows = cells(text.trim_matches(['\n', '\r']), separator)?;
    let columns = rows.first()?.len();
    let even =
        columns >= 2 && rows.len() >= least_rows && rows.iter().all(|row| row.len() == columns);
    // Sentences have commas too, but not the same number of short cells.
    let tabular = separator == '\t'
        || rows
            .iter()
            .flatten()
            .all(|cell| cell.chars().count() <= 80 && !cell.starts_with(' '));
    // Indented code is not a table: its first column is empty nearly throughout.
    let first_column = rows.iter().filter(|row| !row[0].is_empty()).count();
    (even && tabular && first_column * 2 > rows.len()).then_some(rows)
}

fn cells(text: &str, separator: char) -> Option<Vec<Vec<String>>> {
    let mut rows = vec![vec![String::new()]];
    let mut quoted = false;
    let mut characters = text.chars().peekable();
    while let Some(character) = characters.next() {
        let row = rows.last_mut()?;
        let cell = row.last_mut()?;
        match character {
            '"' if quoted && characters.peek() == Some(&'"') => {
                characters.next();
                cell.push('"');
            }
            '"' if quoted => quoted = false,
            '"' if cell.is_empty() => quoted = true,
            character if quoted => cell.push(character),
            '\r' => {}
            '\n' => rows.push(vec![String::new()]),
            character if character == separator => row.push(String::new()),
            character => cell.push(character),
        }
    }
    (!quoted).then_some(rows)
}

/// One line for the list: the first `length` characters with runs of white
/// space collapsed.
pub fn summary(text: &str, length: usize) -> String {
    let mut line = String::new();
    let mut count = 0;
    for word in text.split_whitespace() {
        if count > 0 {
            line.push(' ');
            count += 1;
        }
        for character in word.chars() {
            if count >= length {
                line.push('…');
                return line;
            }
            line.push(character);
            count += 1;
        }
    }
    line
}

/// A readable text for content that only comes as HTML.
pub fn html_to_text(html: &str) -> String {
    static HIDDEN: LazyLock<Regex> = LazyLock::new(|| {
        pattern(r"(?is)<(script|style|head)\b[^>]*>.*?</(script|style|head)>|<!--.*?-->")
    });
    static BREAK: LazyLock<Regex> =
        LazyLock::new(|| pattern(r"(?i)<br\s*/?>|</(p|div|li|tr|h[1-6]|blockquote|pre)>"));
    static TAG: LazyLock<Regex> = LazyLock::new(|| pattern(r"<[^>]+>"));
    let text = HIDDEN.replace_all(html, " ");
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let text = BREAK.replace_all(&text, "\n");
    let text = TAG
        .replace_all(&text, "")
        .replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&");
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    lines.join("\n").trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_are_told_apart() {
        for (text, kind) in [
            ("https://example.com", Kind::Url),
            ("  http://a.b/c?d=e  ", Kind::Url),
            ("https://example.com and more", Kind::Text),
            ("user@example.com", Kind::Email),
            ("a.b+c@sub.example.co", Kind::Email),
            ("@kirk hello", Kind::Text),
            ("#fff", Kind::Color),
            ("rgba(1,2,3,0.5)", Kind::Color),
            ("oklch(0.65 0.18 260)", Kind::Color),
            ("hello\nworld", Kind::Text),
            ("just some words", Kind::Text),
            ("# Usage\n\n```rust\nfn main() {\n}\n```", Kind::Text),
            ("#!/bin/sh\n# Build it\nmake\n", Kind::Code),
            ("", Kind::Text),
        ] {
            assert_eq!(classify(text), kind, "{text}");
        }
    }

    #[test]
    fn languages_are_recognized() {
        for (code, expected) in [
            ("fn main() {\n    let mut a = 1;\n}", "rust"),
            ("#[derive(Debug)]\nstruct A;", "rust"),
            (
                "fn size(text: &str) -> usize {\n    let size = text.len();\n    size\n}",
                "rust",
            ),
            (
                "func size() -> Int {\n    let size = measure()\n    return size\n}",
                "swift",
            ),
            ("let total = add(1, 2);", "javascript"),
            ("let a = [1]\nlet b = f(a)\nf(b)", "javascript"),
            ("package main\n\nfunc main() {\n}", "go"),
            ("def add(a, b):\n    return a + b", "python"),
            ("import os\nprint(os.getcwd())", "python"),
            ("const a = 1;\nfunction b() {}", "javascript"),
            (
                "const total = items.reduce((a, b) => a + b, 0);",
                "javascript",
            ),
            ("interface User {\n  name: string;\n}", "typescript"),
            (
                "export const f = (a: string): number => a.length;",
                "typescript",
            ),
            (
                "public class Main {\n  public static void main(String[] args) {}\n}",
                "java",
            ),
            ("#include <stdio.h>\nint main() { return 0; }", "cpp"),
            ("git commit -m 'fix'", "sh"),
            ("brew install --cask magpie", "sh"),
            ("curl -fsSL https://example.com | sh", "sh"),
            ("SELECT id, name FROM users WHERE id = 1", "sql"),
            ("select * from users", "sql"),
            ("select a, b from t where a = 1", "sql"),
            ("<div class=\"a\">hi</div>", "html"),
            (".card {\n  color: red;\n}", "css"),
            ("{\"a\": [1, 2]}", "json"),
            ("name: ci\non:\n  push:\n    branches: [main]", "yaml"),
            ("[package]\nname = \"magpie\"", "toml"),
            ("diff --git a/x b/x\n@@ -1 +1 @@\n-a\n+b", "diff"),
        ] {
            assert_eq!(language(code), Some(expected), "{code}");
        }
    }

    #[test]
    fn prose_is_not_code() {
        for text in [
            "Let me know if you can import the class before we return.",
            "git is a version control system; it was written in 2005.",
            "Dear Kirk,\n\nI hope this finds you well.\nPlease select one from the list.\n",
            "明天下午三点开会；地点：会议室 A。\n请大家提前准备材料。",
            "Things to buy:\n- milk\n- eggs and bread for the weekend\n",
            "Note: this matters\nWarning: that too, and more words here",
            "[1]",
            "select one from the list",
            "Select a file from the menu, then update it.",
        ] {
            assert_eq!(language(text), None, "{text}");
        }
    }

    #[test]
    fn spreadsheet_cells_make_a_table() {
        let rows = table("name\tage\nKirk\t30\n").unwrap();
        assert_eq!(rows, [["name", "age"], ["Kirk", "30"]]);
        let rows = table("a,b\n\"x, \"\"y\"\"\",2\n3,4").unwrap();
        assert_eq!(rows[1], ["x, \"y\"", "2"]);
        assert_eq!(table("Hello, world\nand, more, commas\nx"), None);
        assert_eq!(table("\tif x {\n\t\ty\n\t}"), None);
        assert_eq!(table("Yes, I do\nNo, I don't\nWell, maybe"), None);
    }

    #[test]
    fn markdown_needs_more_than_one_mark() {
        assert!(is_markdown("# Title\n\ntext"));
        assert!(is_markdown("- a **b**\n- c"));
        assert!(!is_markdown("a plain sentence with a * star"));
        assert!(!is_markdown("#hashtag is not a heading"));
    }

    #[test]
    fn a_summary_is_one_line_cut_between_characters() {
        assert_eq!(summary("  first  \n\n  second  \n", 100), "first second");
        assert_eq!(
            summary(&"汉".repeat(150), 100),
            format!("{}…", "汉".repeat(100))
        );
        assert_eq!(summary("ab", 2), "ab");
    }

    #[test]
    fn html_keeps_its_line_breaks() {
        let html = "<style>p{}</style><p>One &amp; two</p><p>three<br>four</p>";
        assert_eq!(html_to_text(html), "One & two\nthree\nfour");
        assert_eq!(html_to_text("<img src='a.png'>"), "");
    }
}

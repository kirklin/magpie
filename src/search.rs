//! Ranked search over the entries in memory.
//!
//! Every word of the query has to match somewhere: in the title, the content,
//! or the name of the source application. Chinese titles also match by pinyin
//! or its initials, and identifiers by the first letters of their words.

use std::cmp::Ordering;
use std::collections::HashSet;
use std::ops::Range;
use std::sync::Arc;

use chrono::{DateTime, Local};
use memchr::memmem::Finder;
use pinyin::ToPinyinMulti;

use crate::store::{Entry, Kind};
use crate::strings::Strings;

/// Lower case, but every character keeps its length in bytes, so positions in
/// the folded text are positions in the original.
pub fn fold(text: &str) -> String {
    if text.is_ascii() {
        return text.to_ascii_lowercase();
    }
    text.chars()
        .map(|character| {
            let mut lower = character.to_lowercase();
            match (lower.next(), lower.next()) {
                (Some(lower), None) if lower.len_utf8() == character.len_utf8() => lower,
                _ => character,
            }
        })
        .collect()
}

pub struct Hit {
    pub entry: Arc<Entry>,
    /// The parts of the title that matched, in order and without overlaps.
    pub ranges: Vec<Range<usize>>,
    score: f32,
}

struct Term {
    text: String,
    finder: Finder<'static>,
    /// Letters only, so it may be pinyin or initials.
    latin: bool,
    /// The kinds whose name starts with the term.
    kinds: Vec<Kind>,
}

pub struct Query {
    terms: Vec<Term>,
    /// The whole query when it has several words, to favor them in a row.
    phrase: Option<Finder<'static>>,
    kind: Option<Kind>,
}

impl Query {
    pub fn new(text: &str, kind: Option<Kind>, strings: &Strings) -> Self {
        let folded = fold(text.trim());
        let terms: Vec<Term> = folded
            .split_whitespace()
            .map(|word| Term {
                finder: Finder::new(word).into_owned(),
                latin: word.len() >= 2 && word.bytes().all(|byte| byte.is_ascii_lowercase()),
                kinds: Kind::ALL
                    .into_iter()
                    .filter(|kind| {
                        word.chars().count() >= 2 && fold(strings.kind(*kind)).starts_with(word)
                    })
                    .collect(),
                text: word.to_string(),
            })
            .collect();
        Self {
            phrase: (terms.len() > 1).then(|| Finder::new(&folded).into_owned()),
            terms,
            kind,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.terms.is_empty()
    }
}

/// The entries that match, the best first. Without words to look for they keep
/// their order. `contains` looks for a word in the part of a long entry that
/// is not in memory.
pub fn search(
    entries: &[Arc<Entry>],
    query: &Query,
    now: DateTime<Local>,
    contains: impl Fn(i64, &str) -> bool,
) -> Vec<Hit> {
    let mut hits: Vec<Hit> = entries
        .iter()
        .filter(|entry| query.kind.is_none_or(|kind| entry.kind == kind))
        .filter_map(|entry| {
            let (score, ranges) = rank(entry, query, now, &contains)?;
            Some(Hit {
                entry: entry.clone(),
                ranges,
                score,
            })
        })
        .collect();
    if !query.is_empty() {
        // Stable, so equally good matches stay in order of use.
        hits.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(Ordering::Equal));
    }
    hits
}

fn rank(
    entry: &Entry,
    query: &Query,
    now: DateTime<Local>,
    contains: &impl Fn(i64, &str) -> bool,
) -> Option<(f32, Vec<Range<usize>>)> {
    if query.is_empty() {
        return Some((0., Vec::new()));
    }
    let title = fold(&entry.title);
    let mut ranges = Vec::new();
    let mut score = 0.;
    for term in &query.terms {
        score += match_term(entry, &title, term, &mut ranges, contains)?;
    }
    score /= query.terms.len() as f32;
    if let Some(phrase) = &query.phrase
        && (phrase.find(title.as_bytes()).is_some() || phrase.find(entry.body.as_bytes()).is_some())
    {
        score += 25.;
    }
    // A good match from last year still loses to one from this morning.
    let days = (now - entry.used).num_minutes().max(0) as f32 / (24. * 60.);
    score += 20. / (1. + days / 3.);
    score += (entry.copies as f32).ln().min(3.) * 3.;
    if entry.pinned.is_some() {
        score += 12.;
    }
    if entry.named {
        score += 5.;
    }
    ranges.sort_by_key(|range| (range.start, range.end));
    ranges.dedup_by(|next, previous| {
        let overlap = next.start <= previous.end;
        if overlap {
            previous.end = previous.end.max(next.end);
        }
        overlap
    });
    Some((score, ranges))
}

/// How well `term` matches, or `None` if it does not.
fn match_term(
    entry: &Entry,
    title: &str,
    term: &Term,
    ranges: &mut Vec<Range<usize>>,
    contains: &impl Fn(i64, &str) -> bool,
) -> Option<f32> {
    let length = term.text.len();
    let mut in_title = term.finder.find_iter(title.as_bytes()).peekable();
    if in_title.peek().is_some() {
        let mut best = 0f32;
        for start in in_title {
            ranges.push(start..start + length);
            best = best.max(if start == 0 {
                100.
            } else if starts_word(&entry.title, start) {
                85.
            } else {
                65.
            });
        }
        // The more of the title the term covers, the closer the match.
        return Some(best + 15. * length as f32 / title.len() as f32);
    }
    if term.latin
        && let Some(range) = match_pinyin(&entry.title, &term.text)
    {
        let score = if range.start == 0 { 80. } else { 60. };
        ranges.push(range);
        return Some(score);
    }
    if term.latin
        && let Some(letters) = match_initials(&entry.title, &term.text)
    {
        ranges.extend(letters);
        return Some(50.);
    }
    if let Some(start) = term.finder.find(entry.body.as_bytes()) {
        return Some(if starts_word(&entry.body, start) {
            45.
        } else {
            35.
        });
    }
    if let Some(app) = &entry.app
        && fold(&app.name)
            .split_whitespace()
            .any(|word| word.starts_with(&term.text))
    {
        return Some(30.);
    }
    if term.kinds.contains(&entry.kind) {
        return Some(30.);
    }
    (entry.truncated && contains(entry.id, &term.text)).then_some(25.)
}

/// Whether a word starts at `at`: after something that is not a letter or
/// digit, or at an upper case letter inside an identifier.
fn starts_word(text: &str, at: usize) -> bool {
    let before = text[..at].chars().next_back();
    let first = text[at..].chars().next();
    match (before, first) {
        (Some(before), Some(first)) => {
            !before.is_alphanumeric()
                || is_han(before) != is_han(first)
                || (before.is_lowercase() && first.is_uppercase())
        }
        _ => true,
    }
}

fn is_han(character: char) -> bool {
    matches!(character, '\u{3400}'..='\u{9fff}' | '\u{20000}'..='\u{3ffff}')
}

/// Finds Chinese characters whose pinyin spells `term`, each written in full
/// or by its initial: 剪贴板 matches "jiantieban", "jtb" and "jiantb".
fn match_pinyin(title: &str, term: &str) -> Option<Range<usize>> {
    let mut dead_ends = HashSet::new();
    title
        .char_indices()
        .filter(|(_, character)| is_han(*character))
        .find_map(|(start, _)| {
            let length = spelled_from(&title[start..], term, &mut dead_ends)?;
            Some(start..start + length)
        })
}

/// How many bytes of `text` it takes to spell all of `term`. `dead_ends` are
/// the lengths of what was left of both where it did not work out; without
/// them, repeated characters would take forever.
fn spelled(text: &str, term: &str, dead_ends: &mut HashSet<(usize, usize)>) -> Option<usize> {
    if term.is_empty() {
        return Some(0);
    }
    if dead_ends.contains(&(text.len(), term.len())) {
        return None;
    }
    let length = spelled_from(text, term, dead_ends);
    if length.is_none() {
        dead_ends.insert((text.len(), term.len()));
    }
    length
}

fn spelled_from(text: &str, term: &str, dead_ends: &mut HashSet<(usize, usize)>) -> Option<usize> {
    let character = text.chars().next()?;
    let length = character.len_utf8();
    let rest = &text[length..];
    let Some(readings) = character.to_pinyin_multi() else {
        // Latin letters between the characters stand for themselves.
        let after = term.strip_prefix(character.to_ascii_lowercase())?;
        return Some(length + spelled(rest, after, dead_ends)?);
    };
    for reading in readings {
        let syllable = reading.plain();
        let common = syllable
            .chars()
            .zip(term.bytes())
            .take_while(|(letter, typed)| match letter {
                // Keyboards have no ü. Some write 绿 as "lv" and 略 as "lue".
                'ü' => matches!(typed, b'v' | b'u'),
                letter => *letter == char::from(*typed),
            })
            .count();
        let whole = syllable.chars().count();
        // A syllable is complete, or just its first letter, or cut short
        // because the user is still typing it.
        for taken in [whole, common, 1] {
            let fits = taken > 0
                && taken <= common
                && (taken == whole || taken == 1 || taken == term.len());
            if fits && let Some(more) = spelled(rest, &term[taken..], dead_ends) {
                return Some(length + more);
            }
        }
    }
    None
}

/// Finds words whose first letters spell `term`: "gce" matches
/// `get_clipboard_entries` and "cH" `ClipboardHistory`. The words have to
/// follow one another.
fn match_initials(title: &str, term: &str) -> Option<Vec<Range<usize>>> {
    let words: Vec<(usize, char)> = title
        .char_indices()
        .filter(|(at, character)| character.is_ascii_alphabetic() && starts_word(title, *at))
        .map(|(at, character)| (at, character.to_ascii_lowercase()))
        .collect();
    // Two letters would match nearly any sentence.
    if term.len() < 3 {
        return None;
    }
    words
        .windows(term.len())
        .find(|window| window.iter().map(|(_, letter)| *letter).eq(term.chars()))
        .map(|window| window.iter().map(|(at, _)| *at..at + 1).collect())
}

/// Every place in `text` where a word of the query is, for highlighting.
pub fn occurrences(text: &str, query: &str, limit: usize) -> Vec<Range<usize>> {
    let folded = fold(text);
    let query = fold(query);
    let mut ranges: Vec<Range<usize>> = Vec::new();
    for term in query.split_whitespace() {
        let finder = Finder::new(term);
        let found = finder.find_iter(folded.as_bytes()).take(limit);
        ranges.extend(found.map(|start| start..start + term.len()));
    }
    ranges.sort_by_key(|range| (range.start, range.end));
    ranges.dedup_by(|next, previous| {
        let overlap = next.start < previous.end;
        if overlap {
            previous.end = previous.end.max(next.end);
        }
        overlap
    });
    ranges
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::App;
    use crate::strings::Language;

    fn entry(id: i64, title: &str, body: &str) -> Entry {
        Entry {
            id,
            kind: Kind::Text,
            title: title.to_string().into(),
            named: false,
            image: None,
            files: None,
            app: Some(App {
                id: "com.apple.Safari".into(),
                name: "Safari".into(),
            }),
            pinned: None,
            copies: 1,
            used: Local::now(),
            body: fold(body).into(),
            truncated: false,
        }
    }

    fn titles(text: &str) -> Entry {
        entry(0, text, text)
    }

    fn found(entries: Vec<Entry>, query: &str) -> Vec<i64> {
        let entries: Vec<_> = entries.into_iter().map(Arc::new).collect();
        let query = Query::new(query, None, Language::Chinese.strings());
        search(&entries, &query, Local::now(), |_, _| false)
            .iter()
            .map(|hit| hit.entry.id)
            .collect()
    }

    fn highlighted(title: &str, query: &str) -> Vec<String> {
        let query = Query::new(query, None, Language::Chinese.strings());
        let hits = search(&[Arc::new(titles(title))], &query, Local::now(), |_, _| {
            false
        });
        let hit = hits.first().unwrap_or_else(|| panic!("{title} matches"));
        hit.ranges
            .iter()
            .map(|range| title[range.clone()].to_string())
            .collect()
    }

    #[test]
    fn better_matches_come_first() {
        let entries = vec![
            entry(1, "nothing here", "but render is in the content"),
            entry(2, "prerender step", ""),
            entry(3, "how to render", ""),
            entry(4, "render", ""),
        ];
        assert_eq!(found(entries, "render"), [4, 3, 2, 1]);
    }

    #[test]
    fn a_recent_match_beats_an_equal_older_one() {
        let mut old = entry(1, "render loop", "");
        old.used = Local::now() - chrono::Duration::days(60);
        assert_eq!(
            found(vec![old, entry(2, "render loop", "")], "render"),
            [2, 1]
        );
    }

    #[test]
    fn every_word_has_to_match_in_any_order() {
        let entries = || {
            vec![
                entry(1, "the quick brown fox jumps over the lazy dog", ""),
                entry(2, "brown, quick", ""),
                entry(3, "quick start", ""),
            ]
        };
        assert_eq!(found(entries(), "Brown quick"), [2, 1]);
        // Words in a row count for more than a shorter title.
        assert_eq!(found(entries(), "quick brown"), [1, 2]);
    }

    #[test]
    fn pinyin_finds_chinese() {
        for query in [
            "jiantieban",
            "jtb",
            "jiantb",
            "jtieban",
            "jiant",
            "tieban",
            "剪贴",
        ] {
            assert_eq!(found(vec![titles("我的剪贴板")], query), [0], "{query}");
        }
        for query in ["jtbx", "jab", "ian"] {
            assert_eq!(found(vec![titles("我的剪贴板")], query), [0; 0], "{query}");
        }
        for (title, query) in [
            ("绿色方案", "lvse"),
            ("女士", "nvshi"),
            ("旅行计划", "lvxing"),
            ("策略", "celue"),
            ("策略", "celve"),
        ] {
            assert_eq!(found(vec![titles(title)], query), [0], "{query}");
        }
        // Without remembering dead ends this would take minutes.
        let laughter = "哈".repeat(40);
        assert_eq!(match_pinyin(&laughter, &"h".repeat(41)), None);
        // Characters with several readings match by each of them.
        assert_eq!(found(vec![titles("重庆银行")], "cqyh"), [0]);
        assert_eq!(found(vec![titles("重庆银行")], "chongqingyinhang"), [0]);
        assert_eq!(highlighted("我的剪贴板历史", "jtb"), ["剪贴板"]);
        assert_eq!(highlighted("用GPUI重写", "gpui"), ["GPUI"]);
        assert_eq!(highlighted("修复UI问题", "xfui"), ["修复UI"]);
    }

    #[test]
    fn initials_find_identifiers() {
        assert_eq!(
            highlighted("get_clipboard_entries()", "gce"),
            ["g", "c", "e"]
        );
        assert_eq!(highlighted("ClipboardHistoryView", "chv"), ["C", "H", "V"]);
        assert_eq!(
            found(vec![titles("get the clipboard entries")], "gce"),
            [0; 0]
        );
    }

    #[test]
    fn the_source_and_the_kind_are_searched_too() {
        let mut image = entry(1, "1920 × 1080", "");
        image.kind = Kind::Image;
        assert_eq!(found(vec![image, entry(2, "note", "")], "图片"), [1]);
        assert_eq!(found(vec![entry(1, "note", "")], "safari no"), [1]);
    }

    #[test]
    fn long_entries_are_searched_to_the_end() {
        let mut long = entry(7, "start", "start");
        long.truncated = true;
        let entries = [Arc::new(long)];
        let query = Query::new("ending", None, Language::English.strings());
        let hits = search(&entries, &query, Local::now(), |id, term| {
            (id, term) == (7, "ending")
        });
        assert_eq!(hits.len(), 1);
    }

    #[test]
    fn folding_keeps_positions() {
        for text in ["İstanbul ÉCOLE ẞ", "ABC 中文 Ω", "K (kelvin)"] {
            let folded = fold(text);
            assert_eq!(folded.len(), text.len());
            assert!(
                text.char_indices()
                    .map(|(at, _)| at)
                    .eq(folded.char_indices().map(|(at, _)| at))
            );
        }
        assert_eq!(fold("ÉCOLE"), "école");
    }

    #[test]
    fn occurrences_do_not_overlap() {
        assert_eq!(occurrences("abab ABAB", "ab ba", 10), [0..4, 5..9]);
        assert_eq!(occurrences("aaa", "", 10), Vec::<Range<usize>>::new());
    }
}

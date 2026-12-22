use std::{borrow::Cow, fmt::Write, ops::Range, sync::LazyLock};

use regex::Regex;
use scraper::{Html, Node};
use snowball_stemmers_rs::{Algorithm, Stemmer};

use super::SnippetSegment;

static WORD: LazyLock<Regex> = LazyLock::new(|| {
    match Regex::new(
        r"\.?[\p{L}\p{N}][\p{L}\p{N}\p{M}]*(?:[._-][\p{L}\p{N}][\p{L}\p{N}\p{M}]*)*(?:\+\+|#)?",
    ) {
        Ok(regex) => regex,
        Err(error) => panic!("invalid search term pattern: {error}"),
    }
});
static RUSSIAN: LazyLock<Stemmer> = LazyLock::new(|| Stemmer::create(Algorithm::Russian));
static ENGLISH: LazyLock<Stemmer> = LazyLock::new(|| Stemmer::create(Algorithm::English));

/// Function words that say nothing about the topic of a query.
const STOP_WORDS: &[&str] = &[
    "а",
    "без",
    "бы",
    "в",
    "во",
    "где",
    "для",
    "до",
    "его",
    "если",
    "ещё",
    "еще",
    "же",
    "за",
    "зачем",
    "и",
    "из",
    "или",
    "к",
    "как",
    "какая",
    "какие",
    "какое",
    "какой",
    "когда",
    "ли",
    "мне",
    "на",
    "над",
    "но",
    "о",
    "об",
    "от",
    "по",
    "под",
    "почему",
    "при",
    "с",
    "со",
    "так",
    "такая",
    "такие",
    "такое",
    "такой",
    "то",
    "у",
    "что",
    "чтобы",
    "эта",
    "эти",
    "это",
    "этот",
    "я",
    "a",
    "an",
    "and",
    "are",
    "for",
    "how",
    "in",
    "is",
    "of",
    "on",
    "or",
    "the",
    "to",
    "what",
    "with",
];

pub(super) struct Term {
    pub range: Range<usize>,
    pub exact: String,
    pub stem: String,
    pub technical: bool,
    pub aliases: Vec<String>,
}

impl Term {
    pub fn is_stop_word(&self) -> bool {
        self.exact
            .strip_prefix('w')
            .is_some_and(|word| STOP_WORDS.contains(&word))
    }
}

pub(super) fn terms(text: &str) -> impl Iterator<Item = Term> {
    WORD.find_iter(text).map(|token| {
        let lower = token.as_str().to_lowercase();
        let technical = lower.contains(['.', '_', '-', '+', '#']);
        let stem = if !technical {
            encode(&word_stem(&lower), false)
        } else if lower.split('-').all(is_russian_word) {
            let compound = lower
                .split('-')
                .map(word_stem)
                .collect::<Vec<_>>()
                .join("-");
            encode(&compound, true)
        } else {
            encode(&lower, technical)
        };
        Term {
            range: token.range(),
            exact: encode(&lower, technical),
            stem,
            technical,
            aliases: if technical {
                lower
                    .split(['.', '_', '-', '+', '#'])
                    .filter(|part| !part.is_empty())
                    .map(|part| encode(&word_stem(part), false))
                    .collect()
            } else {
                Vec::new()
            },
        }
    })
}

fn is_russian_word(token: &str) -> bool {
    !token.is_empty() && token.chars().all(|c| matches!(c, 'а'..='я' | 'ё'))
}

fn word_stem(token: &str) -> Cow<'_, str> {
    if is_russian_word(token) {
        let normalized = token.replace('ё', "е");
        Cow::Owned(RUSSIAN.stem(&normalized).into_owned())
    } else if token.chars().all(|c| c.is_ascii_lowercase()) {
        ENGLISH.stem(token)
    } else {
        Cow::Borrowed(token)
    }
}

fn encode(token: &str, technical: bool) -> String {
    if !technical {
        return format!("w{token}");
    }
    // FTS5 treats punctuation as separators. Give technical identifiers a
    // disjoint namespace so C, C++, C#, .NET and NET remain distinct.
    let mut result = String::with_capacity(token.len() * 2 + 1);
    result.push('x');
    for byte in token.as_bytes() {
        let _ = write!(result, "{byte:02x}");
    }
    result
}

pub(super) fn normalize_whitespace(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Extracts decoded visible text from an HTML fragment and preserves word
/// boundaries at block elements.
#[must_use]
pub fn plain_html(input: &str) -> String {
    let html = Html::parse_fragment(input);
    let mut result = String::new();
    let mut excluded = 0usize;
    for edge in html.tree.root().traverse() {
        let (node, entering) = match edge {
            ego_tree::iter::Edge::Open(node) => (node, true),
            ego_tree::iter::Edge::Close(node) => (node, false),
        };
        match node.value() {
            Node::Element(element)
                if matches!(
                    element.name(),
                    "head" | "script" | "style" | "template" | "noscript"
                ) || element.attr("hidden").is_some() =>
            {
                if entering {
                    excluded += 1;
                } else {
                    excluded -= 1;
                }
            }
            Node::Text(text) if excluded == 0 && entering => result.push_str(text),
            Node::Element(element) if excluded == 0 && is_block(element.name()) => result.push(' '),
            _ => {}
        }
    }
    normalize_whitespace(&result)
}

fn is_block(name: &str) -> bool {
    matches!(
        name,
        "article"
            | "aside"
            | "blockquote"
            | "br"
            | "caption"
            | "dd"
            | "details"
            | "div"
            | "dl"
            | "dt"
            | "figcaption"
            | "figure"
            | "footer"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "header"
            | "hr"
            | "li"
            | "main"
            | "nav"
            | "ol"
            | "p"
            | "pre"
            | "section"
            | "summary"
            | "table"
            | "td"
            | "th"
            | "tr"
            | "ul"
    )
}

pub(super) fn snippet(
    body: &str,
    keywords: &str,
    title: &str,
    query: &[String],
) -> Vec<SnippetSegment> {
    for value in [body, keywords, title] {
        let hits: Vec<_> = terms(value)
            .filter(|term| {
                query.contains(&term.stem) || term.aliases.iter().any(|alias| query.contains(alias))
            })
            .map(|term| term.range)
            .collect();
        if let Some(first) = hits.first() {
            return excerpt(value, first.start, &hits);
        }
    }
    let fallback = [body, keywords, title]
        .into_iter()
        .find(|value| !value.is_empty());
    fallback.map_or_else(Vec::new, |value| excerpt(value, 0, &[]))
}

fn excerpt(value: &str, focus: usize, hits: &[Range<usize>]) -> Vec<SnippetSegment> {
    const CONTEXT: usize = 55;
    const LENGTH: usize = 220;
    let start = value[..focus]
        .char_indices()
        .rev()
        .nth(CONTEXT)
        .map_or(0, |(position, _)| position);
    let start = value[start..focus]
        .find(' ')
        .filter(|_| start > 0)
        .map_or(start, |position| start + position + 1);
    let end = value[start..]
        .char_indices()
        .nth(LENGTH)
        .map_or(value.len(), |(position, _)| start + position);
    let end = value[focus..end]
        .rfind(' ')
        .filter(|_| end < value.len())
        .map_or(end, |position| focus + position);

    let mut segments = Vec::new();
    let mut cursor = start;
    let mut before = if start > 0 { "…" } else { "" };
    for hit in hits.iter().filter(|hit| hit.end > start && hit.start < end) {
        let hit_start = hit.start.max(start);
        let hit_end = hit.end.min(end);
        push_segment(&mut segments, before, &value[cursor..hit_start], false);
        push_segment(&mut segments, "", &value[hit_start..hit_end], true);
        before = "";
        cursor = hit_end;
    }
    let tail = if end < value.len() {
        Cow::Owned(format!("{}…", &value[cursor..end]))
    } else {
        Cow::Borrowed(&value[cursor..end])
    };
    push_segment(&mut segments, before, &tail, false);
    segments
}

fn push_segment(segments: &mut Vec<SnippetSegment>, prefix: &str, text: &str, matched: bool) {
    if !prefix.is_empty() || !text.is_empty() {
        segments.push(SnippetSegment {
            text: format!("{prefix}{text}"),
            matched,
        });
    }
}

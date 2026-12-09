//! Markdown highlighting for plain text (descriptions): which parts of a
//! text are headings, emphasis, code or quotes, so a frontend can color
//! them while the text stays as written. Line-based and forgiving: it
//! covers the basics (headings, `*emphasis*`, `**strong**`, `` `code` ``,
//! fenced code blocks, `>` quotes, list markers) and leaves anything it
//! doesn't recognize as plain text.

use std::ops::Range;

/// What a highlighted part of a text is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkdownStyle {
    /// A heading's text (`# Title`).
    Heading,
    /// Emphasized or strong text, between its delimiters.
    Emphasis,
    /// Inline code or a line of a fenced code block.
    Code,
    /// The text of a quote (`> …`).
    Quote,
    /// Markup: `#`, `>`, list markers, emphasis delimiters, backticks,
    /// code fences, horizontal rules.
    Syntax,
}

/// The highlighted parts of `text`, as byte ranges in order and not
/// overlapping. Text outside them is plain.
pub fn markdown_spans(text: &str) -> Vec<(Range<usize>, MarkdownStyle)> {
    let mut spans = Vec::new();
    // The open code fence: its character and length.
    let mut fence: Option<(char, usize)> = None;
    let mut start = 0;
    for line in text.split_inclusive('\n') {
        let end = start + line.trim_end_matches(['\n', '\r']).len();
        let line_range = start..end;
        start += line.len();
        if line_range.is_empty() {
            continue;
        }
        let line = &text[line_range.clone()];
        let at = |r: Range<usize>| line_range.start + r.start..line_range.start + r.end;
        if let Some((c, len)) = fence {
            if code_fence(line)
                .is_some_and(|(fc, flen, info)| fc == c && flen >= len && info.is_empty())
            {
                fence = None;
                spans.push((line_range, MarkdownStyle::Syntax));
            } else {
                spans.push((line_range, MarkdownStyle::Code));
            }
            continue;
        }
        if let Some((c, len, _)) = code_fence(line) {
            fence = Some((c, len));
            spans.push((line_range, MarkdownStyle::Syntax));
            continue;
        }
        if horizontal_rule(line) {
            spans.push((line_range, MarkdownStyle::Syntax));
            continue;
        }
        // Quote markers, then a list marker, then a heading or inline text.
        let mut pos = 0;
        let mut base = None;
        while let Some(marker) = quote_marker(&line[pos..]) {
            spans.push((at(pos..pos + marker), MarkdownStyle::Syntax));
            pos += marker;
            base = Some(MarkdownStyle::Quote);
        }
        if let Some(marker) = list_marker(&line[pos..]) {
            spans.push((at(pos..pos + marker), MarkdownStyle::Syntax));
            pos += marker;
        }
        if let Some(marker) = heading_marker(&line[pos..]) {
            spans.push((at(pos..pos + marker), MarkdownStyle::Syntax));
            pos += marker;
            if pos < line.len() {
                spans.push((at(pos..line.len()), MarkdownStyle::Heading));
            }
            continue;
        }
        inline(text, line_range.start + pos..end, base, &mut spans);
    }
    spans
}

/// Highlights inline code and emphasis in `range` of `text`, the rest in
/// `base` (when there is one).
fn inline(
    text: &str,
    range: Range<usize>,
    base: Option<MarkdownStyle>,
    spans: &mut Vec<(Range<usize>, MarkdownStyle)>,
) {
    let bytes = text.as_bytes();
    let mut plain = range.start;
    let flush = |spans: &mut Vec<_>, plain: usize, to: usize| {
        if let Some(style) = base
            && plain < to
        {
            spans.push((plain..to, style));
        }
    };
    let mut i = range.start;
    while i < range.end {
        match bytes[i] {
            b'\\' => i += 2,
            b'`' => {
                let open = run_len(bytes, i, range.end, b'`');
                match find_run(bytes, i + open, range.end, b'`', open, &|_| true) {
                    Some(close) => {
                        flush(spans, plain, i);
                        spans.push((i..i + open, MarkdownStyle::Syntax));
                        if i + open < close {
                            spans.push((i + open..close, MarkdownStyle::Code));
                        }
                        spans.push((close..close + open, MarkdownStyle::Syntax));
                        i = close + open;
                        plain = i;
                    }
                    None => i += open,
                }
            }
            c @ (b'*' | b'_') => {
                let open = run_len(bytes, i, range.end, c);
                let before = text[..i].chars().next_back();
                let after = text[i + open..range.end].chars().next();
                let opens = open <= 3
                    && after.is_some_and(|a| !a.is_whitespace())
                    && (c == b'*' || !before.is_some_and(char::is_alphanumeric));
                let close = opens
                    .then(|| {
                        find_run(bytes, i + open, range.end, c, open, &|at| {
                            let before = text[..at].chars().next_back();
                            let after = text[at + open..].chars().next();
                            before.is_some_and(|b| !b.is_whitespace())
                                && (c == b'*' || !after.is_some_and(char::is_alphanumeric))
                        })
                    })
                    .flatten();
                match close {
                    Some(close) => {
                        flush(spans, plain, i);
                        spans.push((i..i + open, MarkdownStyle::Syntax));
                        inline(text, i + open..close, Some(MarkdownStyle::Emphasis), spans);
                        spans.push((close..close + open, MarkdownStyle::Syntax));
                        i = close + open;
                        plain = i;
                    }
                    None => i += open,
                }
            }
            _ => i += 1,
        }
    }
    flush(spans, plain, range.end);
}

/// How many `c` in a row start at `i` (before `end`).
fn run_len(bytes: &[u8], i: usize, end: usize, c: u8) -> usize {
    bytes[i..end].iter().take_while(|&&b| b == c).count()
}

/// The start of the next run of exactly `len` `c` from `from` (before
/// `end`) that `fits`, skipping escaped characters and code spans (when
/// looking for something else).
fn find_run(
    bytes: &[u8],
    from: usize,
    end: usize,
    c: u8,
    len: usize,
    fits: &dyn Fn(usize) -> bool,
) -> Option<usize> {
    let mut i = from;
    while i < end {
        match bytes[i] {
            b'\\' => i += 2,
            b if b == c => {
                let run = run_len(bytes, i, end, c);
                if run == len && fits(i) {
                    return Some(i);
                }
                i += run;
            }
            b'`' => {
                let open = run_len(bytes, i, end, b'`');
                i = find_run(bytes, i + open, end, b'`', open, &|_| true)
                    .map_or(i + open, |close| close + open);
            }
            _ => i += 1,
        }
    }
    None
}

/// Up to three spaces of indentation, as Markdown allows before block markup.
fn indent(line: &str) -> Option<usize> {
    let n = line.len() - line.trim_start_matches(' ').len();
    (n <= 3).then_some(n)
}

/// A code fence (```` ``` ```` or `~~~`, three or more): its character,
/// length and info string.
fn code_fence(line: &str) -> Option<(char, usize, &str)> {
    let rest = &line[indent(line)?..];
    let c = rest.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let len = rest.len() - rest.trim_start_matches(c).len();
    let info = rest[len..].trim();
    (len >= 3 && !(c == '`' && info.contains('`'))).then_some((c, len, info))
}

/// A horizontal rule: three or more `-`, `*` or `_`, alone on their line.
fn horizontal_rule(line: &str) -> bool {
    let rest = line[indent(line).unwrap_or(line.len())..].trim_end();
    let Some(c) = rest.chars().next().filter(|c| matches!(c, '-' | '*' | '_')) else {
        return false;
    };
    rest.chars().all(|x| x == c || x == ' ') && rest.matches(c).count() >= 3
}

/// The length of a quote marker (`>` and the space after it) starting the
/// line, after its indentation.
fn quote_marker(line: &str) -> Option<usize> {
    let n = indent(line)?;
    line[n..]
        .starts_with('>')
        .then(|| n + 1 + usize::from(line[n + 1..].starts_with(' ')))
}

/// The length of a list marker (`- `, `* `, `+ `, `1. `, `1) `, with a task
/// box `[ ] ` or `[x] ` after it) starting the line, indentation included.
fn list_marker(line: &str) -> Option<usize> {
    let n = line.len() - line.trim_start_matches([' ', '\t']).len();
    let rest = &line[n..];
    let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let bullet = match digits {
        0 => usize::from(rest.starts_with(['-', '*', '+'])),
        1..=9 if rest[digits..].starts_with(['.', ')']) => digits + 1,
        _ => 0,
    };
    if bullet == 0 {
        return None;
    }
    let after = &rest[bullet..];
    let mut len = n + bullet;
    if after.is_empty() {
        return Some(len);
    }
    if !after.starts_with(' ') {
        return None;
    }
    len += 1;
    let task = &after[1..];
    if ["[ ]", "[x]", "[X]"].iter().any(|b| task.starts_with(b))
        && task[3..].chars().next().is_none_or(|c| c == ' ')
    {
        len += 3 + usize::from(task[3..].starts_with(' '));
    }
    Some(len)
}

/// The length of a heading marker (`#` to `######` and the space after it).
fn heading_marker(line: &str) -> Option<usize> {
    let n = indent(line)?;
    let rest = &line[n..];
    let level = rest.len() - rest.trim_start_matches('#').len();
    if !(1..=6).contains(&level) {
        return None;
    }
    let after = &rest[level..];
    if after.is_empty() {
        Some(n + level)
    } else if after.starts_with([' ', '\t']) {
        Some(n + level + 1)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use MarkdownStyle::*;

    /// The highlighted parts as text, to read the tests easily.
    fn parts(text: &str) -> Vec<(&str, MarkdownStyle)> {
        markdown_spans(text)
            .into_iter()
            .map(|(r, s)| (&text[r], s))
            .collect()
    }

    #[test]
    fn plain_text_has_no_spans() {
        assert!(parts("Just a sentence, with snake_case_names and 2 * 3 * 4.").is_empty());
        assert!(parts("").is_empty());
    }

    #[test]
    fn headings() {
        assert_eq!(parts("# Title"), [("# ", Syntax), ("Title", Heading)]);
        assert_eq!(parts("### Sub"), [("### ", Syntax), ("Sub", Heading)]);
        assert!(parts("#hashtag").is_empty());
        assert!(parts("####### seven").is_empty());
    }

    #[test]
    fn emphasis_and_strong() {
        assert_eq!(
            parts("a *b* c"),
            [("*", Syntax), ("b", Emphasis), ("*", Syntax)]
        );
        assert_eq!(
            parts("**bold** and __too__"),
            [
                ("**", Syntax),
                ("bold", Emphasis),
                ("**", Syntax),
                ("__", Syntax),
                ("too", Emphasis),
                ("__", Syntax)
            ]
        );
        // Not emphasis: spaces inside the delimiters, underscores in words.
        assert!(parts("2 * 3 * 4").is_empty());
        assert!(parts("snake_case_name").is_empty());
        assert!(parts("*unclosed").is_empty());
    }

    #[test]
    fn code_spans() {
        assert_eq!(
            parts("run `make *all*` now"),
            [("`", Syntax), ("make *all*", Code), ("`", Syntax)]
        );
        assert_eq!(
            parts("*see `x`*"),
            [
                ("*", Syntax),
                ("see ", Emphasis),
                ("`", Syntax),
                ("x", Code),
                ("`", Syntax),
                ("*", Syntax)
            ]
        );
        assert!(parts("a ` lone backtick").is_empty());
    }

    #[test]
    fn escapes() {
        assert!(parts(r"\*not emphasis\*").is_empty());
    }

    #[test]
    fn code_blocks() {
        let text = "before\n```rust\nlet x = *y*;\n\n```\nafter *a*";
        assert_eq!(
            parts(text),
            [
                ("```rust", Syntax),
                ("let x = *y*;", Code),
                ("```", Syntax),
                ("*", Syntax),
                ("a", Emphasis),
                ("*", Syntax)
            ]
        );
        // An unclosed block runs to the end.
        assert_eq!(parts("~~~\ncode"), [("~~~", Syntax), ("code", Code)]);
    }

    #[test]
    fn quotes() {
        assert_eq!(parts("> quoted"), [("> ", Syntax), ("quoted", Quote)]);
        assert_eq!(
            parts("> > *deep*"),
            [
                ("> ", Syntax),
                ("> ", Syntax),
                ("*", Syntax),
                ("deep", Emphasis),
                ("*", Syntax)
            ]
        );
    }

    #[test]
    fn lists_and_rules() {
        assert_eq!(parts("- item"), [("- ", Syntax)]);
        assert_eq!(parts("  * item"), [("  * ", Syntax)]);
        assert_eq!(parts("12. item"), [("12. ", Syntax)]);
        assert_eq!(parts("- [x] done"), [("- [x] ", Syntax)]);
        assert_eq!(parts("* **b**")[0], ("* ", Syntax));
        assert_eq!(parts("---"), [("---", Syntax)]);
        assert!(parts("-not a list").is_empty());
        assert!(parts("2025. was a year").len() == 1);
    }

    #[test]
    fn spans_are_ordered_and_disjoint() {
        let text = "# H\n> q *e* `c`\n- [ ] **s** _u_\n```\nx\n```\n";
        let spans = markdown_spans(text);
        for pair in spans.windows(2) {
            assert!(pair[0].0.end <= pair[1].0.start, "{spans:?}");
        }
    }

    #[test]
    fn multibyte_text() {
        assert_eq!(
            parts("é *ü* — `ñ`"),
            [
                ("*", Syntax),
                ("ü", Emphasis),
                ("*", Syntax),
                ("`", Syntax),
                ("ñ", Code),
                ("`", Syntax)
            ]
        );
    }
}

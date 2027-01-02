//! Blood source formatter: canonical four-space layout, inline braces, normalized
//! signature clauses, token-aware spacing, and blank-line grouping. It preserves
//! literals and comments verbatim and does not reflow expressions.
use crate::syntax::{position, range};
use lsp_types::Url;
use serde_json::{json, Value};

const PREFERRED_WIDTH: usize = 100;

fn is_protected_kind(kind: &str) -> bool {
    matches!(
        kind,
        "string"
            | "block_string"
            | "raw_string"
            | "bytes_string"
            | "c_string"
            | "char"
            | "line_comment"
            | "doc_comment"
    )
}

fn protected_ranges(src: &str) -> Vec<(usize, usize)> {
    let mut parser = crate::syntax::parser();
    let Some(tree) = parser.parse(src, None) else {
        return Vec::new();
    };
    let mut ranges = Vec::new();
    fn walk(node: tree_sitter::Node, out: &mut Vec<(usize, usize)>) {
        if is_protected_kind(node.kind()) {
            out.push((node.start_byte(), node.end_byte()));
            return;
        }
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            walk(child, out);
        }
    }
    walk(tree.root_node(), &mut ranges);
    ranges.sort_unstable();
    ranges
}

fn block_string_ranges(src: &str) -> Vec<(usize, usize)> {
    let mut parser = crate::syntax::parser();
    let Some(tree) = parser.parse(src, None) else {
        return Vec::new();
    };
    let mut ranges = Vec::new();
    fn walk(node: tree_sitter::Node, out: &mut Vec<(usize, usize)>) {
        if node.kind() == "block_string" {
            out.push((node.start_byte(), node.end_byte()));
            return;
        }
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            walk(child, out);
        }
    }
    walk(tree.root_node(), &mut ranges);
    ranges
}

fn brace_delta(line: &str) -> (i32, i32) {
    let mut deltas = (0, 0);
    let mut in_string = false;
    let mut escaped = false;
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            break;
        }
        if b == b'"' {
            in_string = true;
            i += 1;
            continue;
        }
        match b {
            b'{' => deltas.0 += 1,
            b'}' => deltas.0 -= 1,
            b'(' | b'[' => deltas.1 += 1,
            b')' | b']' => deltas.1 -= 1,
            _ => {}
        }
        i += 1;
    }
    deltas
}

fn leading_closers(line: &str) -> (i32, i32) {
    let mut brace = 0;
    let mut paren = 0;
    for b in line.bytes() {
        match b {
            b'}' => brace -= 1,
            b')' | b']' => paren -= 1,
            _ => break,
        }
    }
    (brace, paren)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Word,
    Number,
    Literal,
    Comment,
    Op,
    Unary,
    OpenParen,
    OpenBracket,
    OpenBrace,
    CloseParen,
    CloseBracket,
    CloseBrace,
    Comma,
    Semi,
    Colon,
    Dot,
    Question,
    At,
    Range,
    Generic,
    BarOpen,
    BarClose,
    BarPair,
    Preserve,
}

#[derive(Clone, Debug)]
struct Tok {
    kind: Kind,
    text: String,
    space_before: bool,
}

fn is_word_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_word_continue(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'#'
}

const MULTI_OPS: &[&str] = &[
    "..=", "->", "=>", "==", "!=", "<=", ">=", "+=", "-=", "*=", "/=", "%=", "&&", "||", "??",
    "|=", "&=", "^=", "..", "::",
];

fn number_end(bytes: &[u8], start: usize) -> usize {
    let mut i = start;
    while i < bytes.len() {
        let b = bytes[i];
        let exponent_sign =
            (b == b'+' || b == b'-') && i > start && matches!(bytes[i - 1], b'e' | b'E');
        let decimal_point = b == b'.' && bytes.get(i + 1).is_some_and(|&n| n != b'.');
        if b.is_ascii_alphanumeric() || b == b'_' || decimal_point || exponent_sign {
            i += 1;
        } else {
            break;
        }
    }
    i
}

fn lex_line(text: &str, absolute_start: usize, protected: &[(usize, usize)]) -> Vec<Tok> {
    let bytes = text.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0usize;
    let mut range_index = 0usize;
    let mut space_before = false;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b' ' || b == b'\t' {
            space_before = true;
            i += 1;
            continue;
        }
        while range_index < protected.len() && protected[range_index].1 <= absolute_start + i {
            range_index += 1;
        }
        if range_index < protected.len()
            && protected[range_index].0 <= absolute_start + i
            && absolute_start + i < protected[range_index].1
        {
            let end = protected[range_index].1.min(absolute_start + text.len());
            let take = end - (absolute_start + i);
            if take == 0 {
                break;
            }
            let chunk = &text[i..i + take];
            let kind = if chunk.starts_with("//") {
                Kind::Comment
            } else {
                Kind::Literal
            };
            tokens.push(Tok {
                kind,
                text: chunk.to_owned(),
                space_before,
            });
            i += take;
            space_before = false;
            continue;
        }
        let rest = &text[i..];
        if is_word_start(b) {
            let mut j = i + 1;
            while j < bytes.len() && is_word_continue(bytes[j]) {
                j += 1;
            }
            tokens.push(Tok {
                kind: Kind::Word,
                text: text[i..j].to_owned(),
                space_before,
            });
            i = j;
        } else if b.is_ascii_digit() {
            let j = number_end(bytes, i);
            tokens.push(Tok {
                kind: Kind::Number,
                text: text[i..j].to_owned(),
                space_before,
            });
            i = j;
        } else if let Some(op) = MULTI_OPS.iter().find(|op| rest.starts_with(**op)) {
            let kind = match *op {
                ".." | "..=" => Kind::Range,
                "::" => Kind::Preserve,
                _ => Kind::Op,
            };
            tokens.push(Tok {
                kind,
                text: (*op).to_owned(),
                space_before,
            });
            i += op.len();
        } else {
            let (kind, len) = match b {
                b'(' => (Kind::OpenParen, 1),
                b'[' => (Kind::OpenBracket, 1),
                b'{' => (Kind::OpenBrace, 1),
                b')' => (Kind::CloseParen, 1),
                b']' => (Kind::CloseBracket, 1),
                b'}' => (Kind::CloseBrace, 1),
                b',' => (Kind::Comma, 1),
                b';' => (Kind::Semi, 1),
                b':' => (Kind::Colon, 1),
                b'.' => (Kind::Dot, 1),
                b'?' => (Kind::Question, 1),
                b'@' => (Kind::At, 1),
                b'!' | b'~' => (Kind::Unary, 1),
                b'<' | b'>' | b'|' | b'&' => (Kind::Preserve, 1),
                b'=' | b'+' | b'-' | b'*' | b'/' | b'%' => (Kind::Op, 1),
                _ => (Kind::Word, 1),
            };
            let len = if kind == Kind::Word {
                let ch = rest.chars().next().map_or(1, char::len_utf8);
                ch
            } else {
                len
            };
            tokens.push(Tok {
                kind,
                text: text[i..i + len].to_owned(),
                space_before,
            });
            i += len;
        }
        space_before = false;
    }
    // `+` and `-` are unary from an operand's point of view only when there is
    // no operand immediately before them.
    for index in 0..tokens.len() {
        if tokens[index].text != "-" && tokens[index].text != "+" {
            continue;
        }
        let unary = match index.checked_sub(1).and_then(|j| tokens.get(j)) {
            None => true,
            Some(prev) => {
                matches!(
                    prev.kind,
                    Kind::Op
                        | Kind::OpenParen
                        | Kind::OpenBracket
                        | Kind::OpenBrace
                        | Kind::Comma
                        | Kind::Semi
                        | Kind::Colon
                        | Kind::Question
                        | Kind::At
                ) || (prev.kind == Kind::Word
                    && matches!(
                        prev.text.as_str(),
                        "return"
                            | "break"
                            | "fail"
                            | "move"
                            | "mut"
                            | "in"
                            | "if"
                            | "while"
                            | "assert"
                            | "else"
                            | "match"
                            | "requires"
                            | "ensures"
                            | "where"
                    ))
            }
        };
        if unary {
            tokens[index].kind = Kind::Unary;
        }
    }
    // Decide whether angle brackets form a generic argument/parameter list or
    // are comparison operators. Generic brackets are written tight; comparison
    // operators get spaces like other binary operators.
    let mut i = 0usize;
    while i < tokens.len() {
        if tokens[i].kind == Kind::Preserve && tokens[i].text == "<" {
            let adjacent = i > 0
                && matches!(
                    tokens[i - 1].kind,
                    Kind::Word | Kind::CloseParen | Kind::CloseBracket
                )
                && !tokens[i].space_before
                && tokens.get(i + 1).is_some_and(|next| !next.space_before);
            if adjacent {
                let mut depth = 0i32;
                let mut matching = None;
                for (j, token) in tokens.iter().enumerate().skip(i + 1) {
                    if token.kind == Kind::Preserve && token.text == "<" && !token.space_before {
                        depth += 1;
                    } else if token.kind == Kind::Preserve
                        && token.text == ">"
                        && !token.space_before
                    {
                        if depth == 0 {
                            matching = Some(j);
                            break;
                        }
                        depth -= 1;
                    } else if matches!(token.kind, Kind::OpenBrace | Kind::CloseBrace | Kind::Semi)
                        || matches!(token.text.as_str(), "==" | "!=" | "&&" | "||" | "=>" | "=")
                    {
                        break;
                    }
                }
                if let Some(j) = matching {
                    let glued_operand = tokens.get(j + 1).is_some_and(|next| {
                        matches!(next.kind, Kind::Word | Kind::Number) && !next.space_before
                    });
                    if !glued_operand {
                        tokens[i].kind = Kind::Generic;
                        tokens[j].kind = Kind::Generic;
                    }
                }
            }
        }
        i += 1;
    }
    for token in &mut tokens {
        if token.kind == Kind::Preserve && (token.text == "<" || token.text == ">") {
            token.kind = Kind::Op;
        }
    }
    // Re-join shift operators after angle classification (they were split so
    // nested generics such as `Vec<Vec<u64>>` tokenize correctly).
    let mut merged: Vec<Tok> = Vec::with_capacity(tokens.len());
    for token in tokens {
        if let Some(last) = merged.last_mut() {
            if last.kind == Kind::Op
                && token.kind == Kind::Op
                && !token.space_before
                && ((last.text == "<" && token.text == "<")
                    || (last.text == ">" && token.text == ">"))
            {
                last.text.push_str(&token.text);
                continue;
            }
        }
        merged.push(token);
    }
    let mut tokens = merged;
    // Canonical closure/type bars: `|x|` stays tight, outer spacing follows the
    // surrounding expression. Binary `|`/`||` remain spaced operators.
    let starts_bar_expr = |index: usize, tokens: &[Tok]| -> bool {
        match index.checked_sub(1).and_then(|i| tokens.get(i)) {
            None => true,
            Some(prev) => {
                matches!(
                    prev.kind,
                    Kind::OpenParen
                        | Kind::OpenBrace
                        | Kind::OpenBracket
                        | Kind::Comma
                        | Kind::Colon
                        | Kind::Op
                        | Kind::Unary
                ) || (prev.kind == Kind::Word
                    && matches!(
                        prev.text.as_str(),
                        "return" | "let" | "move" | "requires" | "ensures" | "from" | "mut"
                    ))
            }
        }
    };
    let mut open_bar: Option<usize> = None;
    for i in 0..tokens.len() {
        if tokens[i].text == "|" && tokens[i].kind == Kind::Preserve {
            if let Some(open) = open_bar.take() {
                tokens[open].kind = Kind::BarOpen;
                tokens[i].kind = Kind::BarClose;
            } else if starts_bar_expr(i, &tokens) {
                open_bar = Some(i);
            } else {
                tokens[i].kind = Kind::Op;
            }
        } else if tokens[i].text == "||" && starts_bar_expr(i, &tokens) {
            tokens[i].kind = Kind::BarPair;
        }
    }
    if let Some(open) = open_bar {
        tokens[open].kind = Kind::Preserve;
    }
    tokens
}

fn space_between(prev: &Tok, cur: &Tok) -> bool {
    if prev.kind == Kind::Preserve || cur.kind == Kind::Preserve {
        return cur.space_before;
    }
    if cur.kind == Kind::Generic || cur.kind == Kind::BarClose {
        return false;
    }
    if prev.kind == Kind::Generic
        && (prev.text == "<" || matches!(cur.kind, Kind::OpenParen | Kind::OpenBracket))
    {
        return false;
    }
    if prev.kind == Kind::BarOpen {
        return false;
    }
    if prev.kind == Kind::BarClose || prev.kind == Kind::BarPair {
        return !matches!(
            cur.kind,
            Kind::CloseParen | Kind::CloseBracket | Kind::Dot | Kind::Question
        );
    }
    if (cur.kind == Kind::BarOpen || cur.kind == Kind::BarPair)
        && matches!(prev.kind, Kind::OpenParen | Kind::OpenBracket)
    {
        return false;
    }
    if cur.kind == Kind::Comment {
        return true;
    }
    if prev.kind == Kind::Comment {
        return false;
    }
    if matches!(prev.kind, Kind::Dot | Kind::At) || matches!(cur.kind, Kind::Dot | Kind::Question) {
        return false;
    }
    if matches!(
        cur.kind,
        Kind::Comma | Kind::Semi | Kind::Colon | Kind::CloseParen | Kind::CloseBracket
    ) {
        return false;
    }
    if cur.kind == Kind::CloseBrace {
        return prev.kind != Kind::OpenBrace;
    }
    if matches!(prev.kind, Kind::OpenParen | Kind::OpenBracket) {
        return false;
    }
    if matches!(prev.kind, Kind::Colon | Kind::Comma) {
        return true;
    }
    if cur.kind == Kind::OpenBrace || prev.kind == Kind::OpenBrace {
        return cur.kind != Kind::CloseBrace;
    }
    if matches!(cur.kind, Kind::OpenParen | Kind::OpenBracket) {
        return match prev.kind {
            Kind::Literal => true,
            Kind::BarClose | Kind::BarPair | Kind::Unary => false,
            Kind::Word
            | Kind::Number
            | Kind::CloseParen
            | Kind::CloseBracket
            | Kind::CloseBrace => {
                prev.kind == Kind::Word
                    && matches!(
                        prev.text.as_str(),
                        "if" | "while"
                            | "match"
                            | "for"
                            | "loop"
                            | "return"
                            | "assert"
                            | "fail"
                            | "try"
                            | "provide"
                            | "scope"
                            | "race"
                            | "all"
                            | "fork"
                            | "with_timeout"
                            | "quote"
                    )
            }
            _ => true,
        };
    }
    if cur.kind == Kind::Unary {
        return true;
    }
    if prev.kind == Kind::Unary {
        return false;
    }
    if matches!(cur.kind, Kind::Op | Kind::Range) || matches!(prev.kind, Kind::Op | Kind::Range) {
        return !matches!(cur.kind, Kind::Range) && !matches!(prev.kind, Kind::Range);
    }
    true
}

fn normalize_code_line(text: &str, absolute_start: usize, protected: &[(usize, usize)]) -> String {
    let tokens = lex_line(text, absolute_start, protected);
    let mut out = String::with_capacity(text.len());
    for (index, token) in tokens.iter().enumerate() {
        if index > 0 && space_between(&tokens[index - 1], token) {
            out.push(' ');
        }
        out.push_str(&token.text);
    }
    out
}

fn triple_quote_count(line: &str) -> usize {
    line.match_indices("\"\"\"").count()
}

fn top_level_marker(trimmed: &str) -> bool {
    trimmed.starts_with("///")
        || trimmed.starts_with("//")
        || trimmed.starts_with('@')
        || trimmed.starts_with("namespace ")
        || [
            "pub ", "priv ", "fn ", "struct ", "enum ", "service ", "trait ", "layer ", "bundle ",
            "const ", "type ", "test ", "prop ", "impl ",
        ]
        .iter()
        .any(|prefix| trimmed.starts_with(prefix))
}

fn needs_blank_before(previous: &str, current: &str) -> bool {
    let prev = previous.trim();
    let attached = prev.starts_with("///") || prev.starts_with('@');
    if current.starts_with("///") || current.starts_with('@') {
        return !attached;
    }
    if current.starts_with("namespace ") {
        return !(prev.starts_with("///") || prev.starts_with("//"));
    }
    !attached
}

/// Splits a header line at top-level effect/clause keywords so long lines can be
/// wrapped the same way as signatures already written on multiple lines.
fn split_clauses(line: &str) -> Vec<String> {
    const KEYWORDS: &[&str] = &[
        "needs", "fails", "from", "where", "requires", "ensures", "provide",
    ];
    let bytes = line.as_bytes();
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut brace = 0i32;
    let mut paren = 0i32;
    let mut in_string = false;
    let mut escaped = false;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            break;
        }
        if b == b'"' {
            in_string = true;
            i += 1;
            continue;
        }
        match b {
            b'{' => brace += 1,
            b'}' => brace -= 1,
            b'(' | b'[' => paren += 1,
            b')' | b']' => paren -= 1,
            _ => {}
        }
        if brace == 0 && paren == 0 && (i == start || bytes[i - 1].is_ascii_whitespace()) {
            for keyword in KEYWORDS {
                if line[i..].starts_with(keyword) {
                    let end = i + keyword.len();
                    let boundary = bytes
                        .get(end)
                        .is_none_or(|b| b.is_ascii_whitespace() || *b == b'{');
                    if boundary && i > start {
                        let head = line[start..i].trim();
                        if !head.is_empty() {
                            parts.push(head.to_owned());
                        }
                        start = i;
                        i = end;
                        break;
                    }
                }
            }
        }
        i += 1;
    }
    let tail = line[start..].trim();
    if !tail.is_empty() {
        parts.push(tail.to_owned());
    }
    parts
}

fn format_headers(lines: &mut Vec<String>, src: &str) {
    let mut parser = crate::syntax::parser();
    let Some(tree) = parser.parse(src, None) else {
        return;
    };
    let mut groups: Vec<(usize, usize)> = Vec::new();
    fn collect(node: tree_sitter::Node, src: &str, groups: &mut Vec<(usize, usize)>) {
        let body_line = match node.kind() {
            "fn_item" | "test_item" => node
                .child_by_field_name("body")
                .map(|body| position(src, body.start_byte()).line as usize),
            "struct_item" | "enum_item" | "service_item" | "trait_item" | "impl_item" => {
                let mut found = None;
                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    if child.kind() == "{" {
                        found = Some(position(src, child.start_byte()).line as usize);
                        break;
                    }
                }
                found
            }
            _ => None,
        };
        if let Some(end) = body_line {
            let start = position(src, node.start_byte()).line as usize;
            if end >= start {
                groups.push((start, end));
            }
        }
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            collect(child, src, groups);
        }
    }
    collect(tree.root_node(), src, &mut groups);
    groups.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
    for (mut start, end) in groups {
        if end >= lines.len() {
            continue;
        }
        while start < end {
            let t = lines[start].trim_start();
            if t.starts_with('@') || t.starts_with("//") {
                start += 1;
            } else {
                break;
            }
        }
        if start > end {
            continue;
        }
        // Skip ranges nested inside a group already replaced by descending order.
        if end >= lines.len() {
            continue;
        }
        if start == end && lines[start].len() <= PREFERRED_WIDTH {
            continue;
        }
        if start == end && !lines[start].trim_end().ends_with('{') {
            continue;
        }
        let base = lines[start].len() - lines[start].trim_start().len();
        let base_ws = " ".repeat(base);
        let continuation_ws = " ".repeat(base + 4);
        let raw_parts: Vec<String> = lines[start..=end]
            .iter()
            .map(|l| l.trim().to_owned())
            .filter(|l| !l.is_empty())
            .collect();
        if raw_parts.is_empty() {
            continue;
        }
        let mut parts: Vec<String> = raw_parts
            .iter()
            .flat_map(|part| split_clauses(part))
            .collect();
        if parts.is_empty() {
            continue;
        }
        let mut has_brace = false;
        if parts.last().is_some_and(|p| p == "{") {
            parts.pop();
            has_brace = true;
        } else if parts.last().is_some_and(|p| p.ends_with('{')) {
            has_brace = true;
            if let Some(last) = parts.last_mut() {
                if let Some(stripped) = last.strip_suffix('{') {
                    *last = stripped.trim_end().to_owned();
                }
            }
        }
        if parts.is_empty() {
            continue;
        }
        let mut replacement: Vec<String> = Vec::new();
        let multiline_params = parts[0].ends_with('(');
        if multiline_params {
            let close_index = parts
                .iter()
                .skip(1)
                .position(|p| p.starts_with(')'))
                .map(|i| i + 1);
            if let Some(close_index) = close_index {
                replacement.extend(parts[..close_index].iter().cloned());
                // Re-indent parameter lines consistently at base + 4.
                for (idx, line) in replacement.iter_mut().enumerate().skip(1) {
                    if idx < close_index {
                        *line = format!("{continuation_ws}{}", line.trim());
                    }
                }
                let close_line = &parts[close_index];
                let tail_parts: Vec<&str> = parts[close_index + 1..]
                    .iter()
                    .map(String::as_str)
                    .collect();
                let close_tail = close_line[1..].trim();
                let mut combined_tail = String::new();
                if !close_tail.is_empty() {
                    combined_tail.push_str(close_tail);
                }
                for tail in &tail_parts {
                    if !combined_tail.is_empty() {
                        combined_tail.push(' ');
                    }
                    combined_tail.push_str(tail);
                }
                let full_close = format!(
                    "{base_ws}){}{}",
                    if combined_tail.is_empty() { "" } else { " " },
                    combined_tail
                );
                let width = full_close.len() + usize::from(has_brace) * 2;
                if width <= PREFERRED_WIDTH || tail_parts.is_empty() {
                    replacement.push(format!("{full_close}{}", if has_brace { " {" } else { "" }));
                } else {
                    replacement.push(format!("{base_ws})"));
                    for (i, tail) in tail_parts.iter().enumerate() {
                        let brace = if has_brace && i + 1 == tail_parts.len() {
                            " {"
                        } else {
                            ""
                        };
                        replacement.push(format!("{continuation_ws}{tail}{brace}"));
                    }
                }
            } else {
                replacement.extend(parts.iter().cloned());
            }
        } else {
            let joined = parts.join(" ");
            let full = format!("{base_ws}{joined}{}", if has_brace { " {" } else { "" });
            if full.len() <= PREFERRED_WIDTH || parts.len() == 1 {
                replacement.push(full);
            } else {
                replacement.push(format!("{base_ws}{}", parts[0]));
                let clauses = &parts[1..];
                for (i, clause) in clauses.iter().enumerate() {
                    let brace = if has_brace && i + 1 == clauses.len() {
                        " {"
                    } else {
                        ""
                    };
                    replacement.push(format!("{continuation_ws}{clause}{brace}"));
                }
            }
        }
        lines.splice(start..=end, replacement);
    }
}

fn normalize_blank_lines(lines: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut depth = 0i32;
    let mut in_block = false;
    for line in lines {
        let trimmed = line.trim().to_owned();
        let trimmed = trimmed.as_str();
        let triples = triple_quote_count(trimmed);
        if in_block {
            out.push(line);
            if triples % 2 == 1 {
                in_block = false;
            }
            continue;
        }
        if trimmed.is_empty() {
            if !out.is_empty() && out.last().is_some_and(|l| !l.trim().is_empty()) {
                out.push(String::new());
            }
            continue;
        }
        let had_triple = triples > 0;
        if triples % 2 == 1 && !trimmed.ends_with("\"\"\"") {
            in_block = true;
        }
        if depth == 0 && top_level_marker(trimmed) && !out.is_empty() {
            if let Some(last) = out.last() {
                if !last.trim().is_empty() && needs_blank_before(last, trimmed) {
                    out.push(String::new());
                }
            }
        }
        let namespace_line = depth == 0 && trimmed.starts_with("namespace ");
        out.push(line);
        if namespace_line {
            out.push(String::new());
        }
        if !had_triple {
            let (braces, _) = brace_delta(trimmed);
            depth = (depth + braces).max(0);
        } else if triples % 2 == 1 {
            // A line with an opening block-string token: toggle after the line
            // only when it did not also close on that line.
            let before = trimmed.matches("\"\"\"").count();
            if before % 2 == 1 && !trimmed.ends_with("\"\"\"") {
                in_block = true;
            }
        }
    }
    while out.last().is_some_and(|l| l.trim().is_empty()) {
        out.pop();
    }
    out
}

/// Formats `src` and returns the complete formatted document.
pub fn format_source(src: &str) -> String {
    let normalized = src.replace("\r\n", "\n").replace('\r', "\n");
    let protected = protected_ranges(&normalized);
    let block_strings = block_string_ranges(&normalized);
    let mut depth = 0i32;
    let mut paren = 0i32;
    let mut offset = 0usize;
    let mut lines: Vec<String> = Vec::new();
    let mut raw_lines: Vec<&str> = normalized.split('\n').collect();
    if raw_lines.last() == Some(&"") {
        raw_lines.pop();
    }
    for line in raw_lines {
        let line_end = offset + line.len();
        let in_block_string = block_strings
            .iter()
            .any(|&(lo, hi)| offset > lo && offset < hi);
        if in_block_string {
            lines.push(line.to_owned());
        } else {
            let trimmed_end = line.trim_end_matches([' ', '\t']);
            let body = trimmed_end.trim_start_matches([' ', '\t']);
            if body.is_empty() {
                lines.push(String::new());
            } else {
                let (close_brace, close_paren) = leading_closers(body);
                let indent_brace = (depth + close_brace).max(0);
                let indent_paren = (paren + close_paren).max(0);
                let body_start = offset + (trimmed_end.len() - body.len());
                let normalized_body = normalize_code_line(body, body_start, &protected);
                let (db, dp) = brace_delta(&normalized_body);
                depth = (depth + db).max(0);
                paren = (paren + dp).max(0);
                let indent = "    ".repeat((indent_brace + indent_paren) as usize);
                lines.push(format!("{indent}{normalized_body}"));
            }
        }
        offset = line_end + 1;
    }
    format_headers(&mut lines, &normalized);
    let lines = normalize_blank_lines(lines);
    let mut out = lines.join("\n");
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

pub fn formatting_edits(src: &str, _uri: &Url) -> Value {
    let formatted = format_source(src);
    if formatted == src {
        return Value::Array(vec![]);
    }
    Value::Array(vec![json!({
        "range": range(src, 0, src.len()),
        "newText": formatted
    })])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indentation_is_idempotent_and_preserves_block_strings() {
        let src = "namespace demo\npub fn main() {\nlet x = 1\nif true {\nstd.sys.Stdio.write_out(\"\"\"keep\n  indentation\n\"\"\")?\n}\n}\n";
        let once = format_source(src);
        assert!(once.contains("    let x = 1"));
        assert!(once.contains("        std.sys.Stdio.write_out"));
        assert!(once.contains("\"\"\"keep\n  indentation\n\"\"\""));
        assert_eq!(format_source(&once), once);
    }

    #[test]
    fn removes_trailing_spaces_and_adds_final_newline() {
        assert_eq!(
            format_source("namespace demo   \npub fn f() {}"),
            "namespace demo\n\npub fn f() {}\n"
        );
    }

    #[test]
    fn collapses_inline_spaces_outside_literals_and_comments() {
        let src = "namespace demo\npub fn main()\nneeds { std.sys.Stdio }\nfails { std.sys.IoError             }\n    {\n    let text = \"a   b\"   // keep   this\n    }\n";
        let out = format_source(src);
        assert!(out.contains("pub fn main() needs { std.sys.Stdio } fails { std.sys.IoError } {\n"));
        assert!(out.contains("    let text = \"a   b\" // keep   this"));
        assert_eq!(format_source(&out), out);
    }

    #[test]
    fn formats_official_braces_spacing_and_signatures() {
        let src = "namespace test_0\n\npub fn main()\nneeds { std.sys.Stdio }\nfails { std.sys.IoError             }\n    {\n    let name=\"Alex\"\n    if name==\"Alex\"{std.sys.Stdio.write_out(\"hi\\n\")?}\n}\n";
        let out = format_source(src);
        assert_eq!(
            out,
            "namespace test_0\n\npub fn main() needs { std.sys.Stdio } fails { std.sys.IoError } {\n    let name = \"Alex\"\n    if name == \"Alex\" { std.sys.Stdio.write_out(\"hi\\n\")? }\n}\n"
        );
        assert_eq!(format_source(&out), out);
    }

    #[test]
    fn wraps_long_signatures_with_continuation_indent() {
        let src = "namespace demo\npub fn seal_and_publish<T: std.Clone + std.Hash>(key: T, payload: std.bytes.Bytes, target: str) -> bool needs { std.sys.Stdio, std.sys.Fs } fails { std.sys.IoError, std.Malformed } {\n    true\n}\n";
        let out = format_source(src);
        assert!(out.contains("pub fn seal_and_publish<T: std.Clone + std.Hash>(key: T, payload: std.bytes.Bytes, target: str) -> bool\n    needs { std.sys.Stdio, std.sys.Fs }\n    fails { std.sys.IoError, std.Malformed } {\n"));
        assert_eq!(format_source(&out), out);
    }

    #[test]
    fn keeps_nested_generics_tight_and_shifts_spaced() {
        assert_eq!(
            format_source("pub fn f(x:Vec<Vec<Option<u64>>>)->u64{0}\n"),
            "pub fn f(x: Vec<Vec<Option<u64>>>) -> u64 { 0 }\n"
        );
        assert_eq!(
            format_source("let x=a<<b\nlet y=a>>b\n"),
            "let x = a << b\nlet y = a >> b\n"
        );
    }

    #[test]
    fn spaces_generics_comparisons_unary_and_closures() {
        let src = "pub fn f<T:Eq>(x:Vec<T>)->i64{if x.len()>0{-1}else{0}}\n";
        assert_eq!(
            format_source(src),
            "pub fn f<T: Eq>(x: Vec<T>) -> i64 { if x.len() > 0 { -1 } else { 0 } }\n"
        );
        assert_eq!(
            format_source("let ok=values.filter{|x:u64|->bool{x>0}}\n"),
            "let ok = values.filter { |x: u64| -> bool { x > 0 } }\n"
        );
        assert_eq!(
            format_source("let ok=!(a==b)&&-(c+1)>0\n"),
            "let ok = !(a == b) && -(c + 1) > 0\n"
        );
    }

    #[test]
    fn preserves_multiline_parameters_and_spaces_tokens_safely() {
        let src = "namespace demo\npub fn scan(\na:[u8],\ncount:u64,\n) fails { std.Malformed } {\nlet n=count+1u64\nstd.text.len(\"a  b\")+ n\n}\n";
        let out = format_source(src);
        assert!(out.contains(
            "pub fn scan(\n    a: [u8],\n    count: u64,\n) fails { std.Malformed } {\n"
        ));
        assert!(out.contains("    let n = count + 1u64\n"));
        assert!(out.contains("    std.text.len(\"a  b\") + n\n"));
        assert_eq!(format_source(&out), out);
    }
}

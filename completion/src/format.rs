//! Conservative, syntax-aware whitespace formatter. It never rewrites tokens,
//! strings or comments; it only normalizes line endings, indentation and
//! trailing whitespace using the Tree-sitter parse tree for multiline strings.
use crate::syntax::range;
use lsp_types::Url;
use serde_json::{json, Value};

fn protected_ranges(src: &str, kind: &str) -> Vec<(usize, usize)> {
    let mut parser = crate::syntax::parser();
    let Some(tree) = parser.parse(src, None) else {
        return Vec::new();
    };
    let mut ranges = Vec::new();
    fn walk(node: tree_sitter::Node, kind: &str, out: &mut Vec<(usize, usize)>) {
        if node.kind() == kind {
            out.push((node.start_byte(), node.end_byte()));
            return;
        }
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            walk(child, kind, out);
        }
    }
    walk(tree.root_node(), kind, &mut ranges);
    ranges
}

fn literal_ranges(src: &str) -> Vec<(usize, usize)> {
    let mut parser = crate::syntax::parser();
    let Some(tree) = parser.parse(src, None) else {
        return Vec::new();
    };
    let mut ranges = Vec::new();
    fn walk(node: tree_sitter::Node, out: &mut Vec<(usize, usize)>) {
        if matches!(
            node.kind(),
            "string"
                | "block_string"
                | "raw_string"
                | "bytes_string"
                | "c_string"
                | "char"
                | "line_comment"
                | "doc_comment"
        ) {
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

/// Collapse runs of spaces/tabs outside strings and comments to one space.
fn normalize_inline_spaces(
    text: &str,
    absolute_start: usize,
    protected: &[(usize, usize)],
) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    while i < bytes.len() {
        let abs = absolute_start + i;
        if let Some(&(_, hi)) = protected.iter().find(|&&(lo, hi)| lo <= abs && abs < hi) {
            let take = (hi.min(absolute_start + bytes.len()) - abs).max(1);
            out.push_str(&text[i..i + take]);
            i += take;
            continue;
        }
        let b = bytes[i];
        if b == b' ' || b == b'\t' {
            while i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\t') {
                i += 1;
            }
            if i < bytes.len() {
                out.push(' ');
            }
        } else {
            let c = text[i..].chars().next().unwrap();
            out.push(c);
            i += c.len_utf8();
        }
    }
    out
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

/// Formats `src` and returns the complete formatted document.
pub fn format_source(src: &str) -> String {
    let normalized = src.replace("\r\n", "\n").replace('\r', "\n");
    let protected = literal_ranges(&normalized);
    let block_strings = protected_ranges(&normalized, "block_string");
    let mut out = String::with_capacity(normalized.len() + 1);
    let mut depth = 0i32;
    let mut paren = 0i32;
    let mut offset = 0usize;
    let mut lines: Vec<&str> = normalized.split('\n').collect();
    if lines.last() == Some(&"") {
        lines.pop();
    }
    for line in lines {
        let line_end = offset + line.len();
        let in_block_string = block_strings
            .iter()
            .any(|&(lo, hi)| offset > lo && offset < hi);
        if in_block_string {
            out.push_str(line);
            out.push('\n');
        } else {
            let trimmed_end = line.trim_end_matches([' ', '\t']);
            let body = trimmed_end.trim_start_matches([' ', '\t']);
            if !body.is_empty() {
                let (close_brace, close_paren) = leading_closers(body);
                let indent_brace = (depth + close_brace).max(0);
                let indent_paren = (paren + close_paren).max(0);
                for _ in 0..(indent_brace + indent_paren) {
                    out.push_str("    ");
                }
                let body_start = offset + (trimmed_end.len() - body.len());
                let body = normalize_inline_spaces(body, body_start, &protected);
                out.push_str(&body);
                let (db, dp) = brace_delta(&body);
                depth = (depth + db).max(0);
                paren = (paren + dp).max(0);
            }
            out.push('\n');
        }
        offset = line_end + 1;
    }
    // Keep exactly one final newline, and never modify content inside a string.
    while out.ends_with("\n\n") && !normalized.ends_with("\n\n") {
        out.pop();
    }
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
            "namespace demo\npub fn f() {}\n"
        );
    }

    #[test]
    fn collapses_inline_spaces_outside_literals_and_comments() {
        let src = "namespace demo\npub fn main()\nneeds { std.sys.Stdio }\nfails { std.sys.IoError             }\n    {\n    let text = \"a   b\"   // keep   this\n    }\n";
        let out = format_source(src);
        assert!(out.contains("fails { std.sys.IoError }\n{\n"));
        assert!(out.contains("    let text = \"a   b\" // keep   this\n"));
        assert_eq!(format_source(&out), out);
    }
}

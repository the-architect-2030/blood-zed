//! Conservative, syntax-aware whitespace formatter. It never rewrites tokens,
//! strings or comments; it only normalizes line endings, indentation and
//! trailing whitespace using the Tree-sitter parse tree for multiline strings.
use crate::syntax::range;
use lsp_types::Url;
use serde_json::{json, Value};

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
            b'{' => brace += 1,
            b'(' | b'[' => paren += 1,
            b')' | b']' => paren -= 1,
            b'}' => brace -= 1,
            _ => break,
        }
    }
    (brace, paren)
}

/// Formats `src` and returns the complete formatted document.
pub fn format_source(src: &str) -> String {
    let normalized = src.replace("\r\n", "\n").replace('\r', "\n");
    let strings = block_string_ranges(&normalized);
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
        let in_string = strings.iter().any(|&(lo, hi)| offset > lo && offset < hi);
        if in_string {
            out.push_str(line);
            out.push('\n');
        } else {
            let trimmed = line.trim_end_matches([' ', '\t']);
            let body = trimmed.trim_start_matches([' ', '\t']);
            if !body.is_empty() {
                let (close_brace, close_paren) = leading_closers(body);
                let indent_brace = (depth + close_brace).max(0);
                let indent_paren = (paren + close_paren).max(0);
                for _ in 0..(indent_brace + indent_paren) {
                    out.push_str("    ");
                }
                out.push_str(body);
                let (db, dp) = brace_delta(body);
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
}

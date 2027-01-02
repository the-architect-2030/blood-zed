use crate::syntax::{children, field, namespace, parser, text};
use lsp_types::CompletionItemKind as Kind;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};
use tree_sitter::{Node, Parser};
use walkdir::WalkDir;

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Symbol {
    pub kind: Kind,
    pub signature: String,
    pub docs: String,
    pub ty: String,
    pub receiver: String,
    pub params: Vec<String>,
    pub prelude: bool,
    pub service: bool,
    pub private: bool,
    pub namespace: String,
}

pub type Symbols = BTreeMap<String, Symbol>;

pub fn qualify(ns: &str, name: &str) -> String {
    if ns.is_empty() || name == ns || name.strip_prefix(ns).is_some_and(|s| s.starts_with('.')) {
        name.to_owned()
    } else {
        format!("{ns}.{name}")
    }
}

fn docs(node: Node, src: &str) -> String {
    let mut lines = Vec::new();
    let mut prev = node.prev_named_sibling();
    while let Some(n) = prev.filter(|n| n.kind() == "doc_comment") {
        lines.push(text(n, src).trim_start_matches('/').trim());
        prev = n.prev_named_sibling();
    }
    lines.reverse();
    lines.join("\n")
}

fn collect(node: Node, src: &str, ns: &str, owner: &str, private: bool, out: &mut Symbols) {
    let kind = match node.kind() {
        "struct_item" => Kind::STRUCT,
        "service_item" | "trait_item" => Kind::INTERFACE,
        "layer_item" | "bundle_item" => Kind::MODULE,
        "const_item" => Kind::CONSTANT,
        "type_item" => Kind::TYPE_PARAMETER,
        "enum_item" => Kind::ENUM,
        "variant" => Kind::ENUM_MEMBER,
        "field" => Kind::FIELD,
        "fn_item" => Kind::FUNCTION,
        _ => return,
    };
    // Blood's `name` field repeats once per dotted segment.
    let mut cursor = node.walk();
    let name = node
        .children_by_field_name("name", &mut cursor)
        .filter(|n| n.is_named())
        .map(|n| text(n, src))
        .collect::<Vec<_>>()
        .join(".");
    if name.is_empty() {
        return;
    }
    let path = qualify(owner, &name);
    let private =
        private || children(node).any(|n| n.kind() == "visibility" && text(n, src) == "priv");
    let prelude = children(node).any(|n| n.kind() == "attribute" && text(n, src) == "@prelude");
    let start = children(node)
        .take_while(|n| n.kind() == "attribute")
        .last()
        .map_or(node.start_byte(), |n| n.end_byte());
    let end = node
        .child_by_field_name("body")
        .map(|n| n.start_byte())
        .or_else(|| {
            (0..node.child_count())
                .filter_map(|i| node.child(i as u32))
                .find(|n| matches!(n.kind(), "{" | "="))
                .map(|n| n.start_byte())
        })
        .unwrap_or(node.end_byte());
    let signature = src
        .get(start..end)
        .unwrap_or("")
        .trim_end_matches([';', ' ', '='])
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let receiver = node
        .child_by_field_name("parameters")
        .and_then(|p| children(p).find(|n| n.kind() == "parameter"))
        .map_or("", |n| field(n, "type", src));
    let params = node
        .child_by_field_name("parameters")
        .into_iter()
        .flat_map(children)
        .filter(|n| n.kind() == "parameter")
        .map(|n| {
            text(n, src)
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect();
    let ty = field(
        node,
        if kind == Kind::FUNCTION {
            "return"
        } else {
            "type"
        },
        src,
    );
    out.insert(
        path.clone(),
        Symbol {
            kind,
            signature,
            docs: docs(node, src),
            ty: ty.to_owned(),
            receiver: receiver.to_owned(),
            params,
            prelude,
            service: matches!(node.kind(), "service_item" | "bundle_item")
                || node.child_by_field_name("bundle").is_some(),
            private,
            namespace: ns.to_owned(),
        },
    );
    if matches!(
        node.kind(),
        "struct_item" | "enum_item" | "service_item" | "trait_item"
    ) {
        for child in children(node) {
            collect(child, src, ns, &path, private, out);
        }
    }
}

pub fn declarations(root: Node, src: &str) -> Symbols {
    let mut ns = String::new();
    let mut symbols = Symbols::new();
    for item in children(root) {
        if item.kind() == "namespace_item" {
            ns = namespace(item, src);
        } else {
            collect(item, src, &ns, &ns, false, &mut symbols);
        }
    }
    symbols
}

pub fn read_file(parser: &mut Parser, path: &Path) -> Option<Symbols> {
    let src = fs::read_to_string(path).ok()?;
    let tree = parser.parse(&src, None)?;
    Some(declarations(tree.root_node(), &src))
}

#[derive(Debug)]
pub struct SourceFile {
    pub text: String,
    pub symbols: Symbols,
}

pub fn source_file(parser: &mut Parser, text: String) -> SourceFile {
    let symbols = parser
        .parse(&text, None)
        .map(|tree| declarations(tree.root_node(), &text))
        .unwrap_or_default();
    SourceFile { text, symbols }
}

pub fn read_source(parser: &mut Parser, path: &Path) -> Option<SourceFile> {
    Some(source_file(parser, fs::read_to_string(path).ok()?))
}

fn project_paths(root: &Path) -> Vec<PathBuf> {
    WalkDir::new(root)
        .into_iter()
        .filter_entry(|e| {
            let name = e.file_name().to_string_lossy();
            !name.starts_with('.')
                && !matches!(
                    name.as_ref(),
                    "target" | "node_modules" | "dist" | "build" | "vendor"
                )
        })
        .flatten()
        .filter(|e| {
            let name = e.file_name().to_string_lossy();
            e.file_type().is_file()
                && name.ends_with(".blood")
                && !matches!(name.as_ref(), "workspace.blood" | "package.blood")
        })
        .map(|e| e.into_path())
        .collect()
}

/// Reads the project's Blood files once; callers update changed open buffers
/// in place instead of rescanning the tree.
pub fn scan_sources(root: &Path) -> BTreeMap<PathBuf, SourceFile> {
    project_paths(root)
        .into_par_iter()
        .map_init(parser, |p, path| {
            read_source(p, &path).map(|source| (path, source))
        })
        .flatten()
        .collect()
}

pub fn scan(root: &Path, standard: bool) -> BTreeMap<PathBuf, Symbols> {
    let paths: Vec<_> = WalkDir::new(root)
        .into_iter()
        .filter_entry(|e| {
            let name = e.file_name().to_string_lossy();
            !name.starts_with('.')
                && !matches!(
                    name.as_ref(),
                    "target" | "node_modules" | "dist" | "build" | "vendor"
                )
        })
        .flatten()
        .filter(|e| {
            let name = e.file_name().to_string_lossy();
            e.file_type().is_file()
                && name.ends_with(".blood")
                && !matches!(name.as_ref(), "workspace.blood" | "package.blood")
                && !(standard && name.ends_with("_tests.blood"))
        })
        .map(|e| e.into_path())
        .collect();
    paths
        .into_par_iter()
        .map_init(parser, |p, path| {
            let mut symbols = read_file(p, &path)?;
            if standard {
                symbols.retain(|name, s| {
                    !s.private && name.starts_with("std.") && !name.starts_with("std.rt.")
                });
            }
            Some((path, symbols))
        })
        .flatten()
        .collect()
}

// Maintainers regenerate this snapshot when updating the supported Blood release.
// BTreeMap keeps the output deterministic even when parsing files in parallel.
pub fn export_std(root: &Path, mut output: impl Write) -> io::Result<()> {
    let symbols: Symbols = scan(root, true).into_values().flatten().collect();
    for required in ["std.text.len", "std.Vec", "std.sys.Stdio.write_out"] {
        if !symbols.contains_key(required) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Missing {required} in {}", root.display()),
            ));
        }
    }
    for entry in symbols {
        serde_json::to_writer(&mut output, &entry)?;
        writeln!(output)?;
    }
    output.flush()
}

pub fn standard_library() -> Symbols {
    include_str!("../std.jsonl")
        .lines()
        .map(|line| {
            serde_json::from_str::<(String, Symbol)>(line)
                .expect("invalid bundled standard library index")
        })
        .collect()
}

pub fn read_index(text: &str) -> io::Result<Symbols> {
    let mut symbols = Symbols::new();
    for line in text.lines() {
        let (name, symbol) = serde_json::from_str(line)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        symbols.insert(name, symbol);
    }
    Ok(symbols)
}

pub fn write_index(mut output: impl Write, symbols: &Symbols) -> io::Result<()> {
    for (name, symbol) in symbols {
        serde_json::to_writer(&mut output, &(name, symbol))?;
        writeln!(output)?;
    }
    output.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_std_names() {
        let map = standard_library();
        for expected in ["std.text.len", "std.Vec", "std.sys.Stdio.write_out"] {
            assert!(!map[expected].signature.is_empty());
        }
        assert!(map["std.Vec"].prelude);
        assert!(map["std.sys.Stdio.write_out"]
            .docs
            .contains("standard output"));
        assert!(map.iter().all(|(name, s)| name.starts_with("std.")
            && !s.private
            && !name.starts_with("std.rt.")));
    }

    #[test]
    fn semantic_rules_are_valid_json() {
        let rules: serde_json::Value = serde_json::from_str(include_str!(
            "../../languages/blood/semantic_token_rules.json"
        ))
        .unwrap();
        assert!(rules.as_array().is_some_and(|r| !r.is_empty()));
    }

    #[test]
    fn zed_queries_match_the_parser() {
        let parser = parser();
        for query in [
            include_str!("../../languages/blood/brackets.scm"),
            include_str!("../../languages/blood/highlights.scm"),
            include_str!("../../languages/blood/indents.scm"),
            include_str!("../../languages/blood/outline.scm"),
        ] {
            tree_sitter::Query::new(&parser.language().unwrap(), query).unwrap();
        }
    }

    #[test]
    fn bracket_query_matches_interpolation_braces() {
        use tree_sitter::StreamingIterator;
        let src = "namespace t\npub fn f(x: u64) { let s = \"${x}\" }\n";
        let mut parser = parser();
        let tree = parser.parse(src, None).unwrap();
        let query = tree_sitter::Query::new(
            &parser.language().unwrap(),
            include_str!("../../languages/blood/brackets.scm"),
        )
        .unwrap();
        let mut cursor = tree_sitter::QueryCursor::new();
        let mut matches = cursor.matches(&query, tree.root_node(), src.as_bytes());
        let mut found = false;
        while let Some(m) = matches.next() {
            let mut open = None;
            let mut close = None;
            for capture in m.captures {
                match query.capture_names()[capture.index as usize] {
                    "open" => open = Some(text(capture.node, src)),
                    "close" => close = Some(text(capture.node, src)),
                    _ => {}
                }
            }
            if open == Some("${") && close == Some("}") {
                found = true;
            }
        }
        assert!(found, "interpolation pair must be matched by brackets.scm");
    }

    #[test]
    fn indent_queries_keep_outer_blocks_after_inline_calls() {
        use tree_sitter::StreamingIterator;
        let src = "namespace dwellers\npub fn main() {\n    let xs: Vec<Identity> = []\n    xs.push(Identity { id: 1, name: \"Word\" })\n\n}\n";
        let tree = parser().parse(src, None).unwrap();
        let parser = parser();
        let query = tree_sitter::Query::new(
            &parser.language().unwrap(),
            include_str!("../../languages/blood/indents.scm"),
        )
        .unwrap();
        let mut cursor = tree_sitter::QueryCursor::new();
        let mut matches = cursor.matches(&query, tree.root_node(), src.as_bytes());
        let mut saw_block = false;
        while let Some(m) = matches.next() {
            for capture in m.captures {
                let name = query.capture_names()[capture.index as usize];
                assert_ne!(name, "outdent");
                if name == "indent" && capture.node.kind() == "block" {
                    saw_block = true;
                }
            }
        }
        assert!(saw_block);
    }
}

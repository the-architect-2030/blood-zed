use crate::syntax::{children, field, namespace, parser, text};
use lsp_types::CompletionItemKind as Kind;
use rayon::prelude::*;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};
use tree_sitter::{Node, Parser};
use walkdir::WalkDir;

#[derive(Debug)]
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

pub fn standard_library() -> Symbols {
    let root = std::env::var_os("BLOOD_SOURCE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("BLOOD_SOURCE")));
    let symbols: Symbols = scan(&root.join("std"), true)
        .into_values()
        .flatten()
        .collect();
    if symbols.is_empty() {
        eprintln!("No Blood standard library found under {}", root.display());
    }
    symbols
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn std_names() {
        for (file, expected) in [
            ("text.blood", "std.text.len"),
            ("vec.blood", "std.Vec"),
            ("sys/host.blood", "std.sys.Stdio.write_out"),
        ] {
            let src =
                fs::read_to_string(Path::new(env!("BLOOD_SOURCE")).join("std").join(file)).unwrap();
            let tree = parser().parse(&src, None).unwrap();
            let root = tree.root_node();
            let map = declarations(root, &src);
            assert!(map.contains_key(expected), "missing {expected} from {file}");
            assert!(!map[expected].private);
            assert!(!map[expected].signature.is_empty());
        }
    }
}

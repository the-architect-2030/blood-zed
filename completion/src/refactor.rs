//! Project-wide navigation, safe edits, diagnostics quick fixes and semantic tokens.
use crate::{
    index::{qualify, SourceFile, Symbols},
    query,
    syntax::{ancestors, children, field, namespace, offset, position, range, text, LineIndex},
};
use lsp_types::{CompletionItemKind as Kind, Position, Url};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use tree_sitter::{Node, Parser};

#[derive(Clone, Debug)]
struct Occurrence {
    file: PathBuf,
    start: usize,
    end: usize,
    is_declaration: bool,
}

#[derive(Clone, Debug)]
struct Target {
    name: String,
    key: Option<String>,
    namespace: String,
    local_scope: Option<(usize, usize)>,
    local_binding: Option<usize>,
    is_std: bool,
}

fn ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn ident_at(src: &str, at: usize) -> Option<(usize, usize, String)> {
    let bytes = src.as_bytes();
    let mut i = at.min(bytes.len());
    if i == bytes.len() || !ident_byte(bytes[i]) {
        if i == 0 || !ident_byte(bytes[i - 1]) {
            return None;
        }
        i -= 1;
    }
    let mut lo = i;
    while lo > 0 && ident_byte(bytes[lo - 1]) {
        lo -= 1;
    }
    let mut hi = i + 1;
    while hi < bytes.len() && ident_byte(bytes[hi]) {
        hi += 1;
    }
    let word = src[lo..hi].to_owned();
    if word.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        return None;
    }
    Some((lo, hi, word))
}

fn namespace_at(root: Node, src: &str, at: usize) -> String {
    children(root)
        .take_while(|n| n.start_byte() < at)
        .filter(|n| n.kind() == "namespace_item")
        .last()
        .map(|n| namespace(n, src))
        .unwrap_or_default()
}

fn simple_pattern(node: Node, src: &str, word: &str) -> bool {
    text(node, src) == word && node.kind() != "string"
}

fn enclosing_local_scope(node: Node) -> Option<(usize, usize)> {
    ancestors(node)
        .find(|n| {
            matches!(
                n.kind(),
                "fn_item" | "test_item" | "closure" | "source_file"
            )
        })
        .map(|n| (n.start_byte(), n.end_byte()))
}

fn is_local_declaration(node: Node, src: &str, ident_range: (usize, usize)) -> bool {
    for anc in ancestors(node).skip(1) {
        if ident_range.0 < anc.start_byte() || ident_range.1 > anc.end_byte() {
            break;
        }
        match anc.kind() {
            "parameter" | "closure_parameter" | "block_params" => {
                if let Some(name) = anc.child_by_field_name("name") {
                    if name.start_byte() == ident_range.0 && name.end_byte() == ident_range.1 {
                        return true;
                    }
                }
                // block_params has one `name` field per parameter.
                if anc.kind() == "block_params" {
                    for i in 0..anc.child_count() as u32 {
                        if anc.field_name_for_child(i) == Some("name")
                            && anc.child(i).is_some_and(|c| {
                                c.start_byte() == ident_range.0 && c.end_byte() == ident_range.1
                            })
                        {
                            return true;
                        }
                    }
                }
            }
            "let_statement" => {
                if let Some(pattern) = anc.child_by_field_name("pattern") {
                    if pattern.start_byte() == ident_range.0
                        && pattern.end_byte() == ident_range.1
                        && text(pattern, src) == &src[ident_range.0..ident_range.1]
                    {
                        return true;
                    }
                }
            }
            "for_expr" => {
                if let Some(pattern) = anc.child_by_field_name("pattern") {
                    if pattern.byte_range().start == ident_range.0
                        && pattern.byte_range().end == ident_range.1
                        && simple_pattern(pattern, src, &src[ident_range.0..ident_range.1])
                    {
                        return true;
                    }
                }
            }
            "fn_item" | "test_item" | "struct_item" | "enum_item" => return false,
            _ => {}
        }
    }
    false
}

fn global_declaration(node: Node, src: &str, ident: Node) -> Option<String> {
    for anc in ancestors(node).skip(1) {
        if matches!(
            anc.kind(),
            "fn_item"
                | "struct_item"
                | "enum_item"
                | "service_item"
                | "trait_item"
                | "layer_item"
                | "bundle_item"
                | "const_item"
                | "type_item"
                | "field"
                | "variant"
        ) {
            let mut cursor = anc.walk();
            let names: Vec<Node> = anc
                .children_by_field_name("name", &mut cursor)
                .filter(|n| n.is_named())
                .collect();
            if names
                .iter()
                .any(|n| n.start_byte() == ident.start_byte() && n.end_byte() == ident.end_byte())
            {
                let mut full = names
                    .iter()
                    .map(|n| text(*n, src))
                    .collect::<Vec<_>>()
                    .join(".");
                if matches!(anc.kind(), "field" | "variant" | "fn_item") {
                    let mut parent = anc.parent();
                    while let Some(p) = parent {
                        if matches!(
                            p.kind(),
                            "struct_item" | "enum_item" | "service_item" | "trait_item"
                        ) {
                            let mut owner_cursor = p.walk();
                            let owner: Vec<String> = p
                                .children_by_field_name("name", &mut owner_cursor)
                                .filter(|n| n.is_named())
                                .map(|n| text(n, src).to_owned())
                                .collect();
                            if !owner.is_empty() {
                                full = format!("{}.{}", owner.join("."), full);
                            }
                            break;
                        }
                        if matches!(p.kind(), "fn_item" | "source_file") {
                            break;
                        }
                        parent = p.parent();
                    }
                }
                return Some(full);
            }
            if let Some(name_node) = anc.child_by_field_name("name") {
                if name_node.byte_range().contains(&ident.start_byte())
                    && text(name_node, src).ends_with(&src[ident.byte_range()])
                {
                    return Some(text(name_node, src).to_owned());
                }
            }
        }
    }
    None
}

fn find_local_binding(
    root: Node,
    src: &str,
    at: usize,
    word: &str,
) -> Option<(usize, (usize, usize))> {
    let mut best: Option<(usize, (usize, usize))> = None;
    // Find the smallest enclosing scopes first, and inside each block look for
    // the latest binding that precedes the use.
    for scope in ancestors(root.descendant_for_byte_range(at, at + 1)?).collect::<Vec<_>>() {
        match scope.kind() {
            "fn_item" | "test_item" | "closure" => {
                for child in children(scope).filter(|n| n.start_byte() < at) {
                    if child.kind() == "parameters" {
                        for p in children(child).filter(|p| p.kind() == "parameter") {
                            if field(p, "name", src) == word && p.end_byte() <= at {
                                let binding = p
                                    .child_by_field_name("name")
                                    .map_or(p.start_byte(), |n| n.start_byte());
                                if best.is_none_or(|(_, (_, end))| scope.end_byte() <= end) {
                                    best = Some((binding, (scope.start_byte(), scope.end_byte())));
                                }
                            }
                        }
                    } else if child.kind() == "closure_parameter"
                        && field(child, "name", src) == word
                    {
                        let binding = child
                            .child_by_field_name("name")
                            .map_or(child.start_byte(), |n| n.start_byte());
                        best = Some((binding, (scope.start_byte(), scope.end_byte())));
                    }
                }
            }
            "block" => {
                for stmt in children(scope).take_while(|n| n.end_byte() <= at) {
                    let n = if stmt.kind() == "statement" {
                        stmt.named_child(0).unwrap_or(stmt)
                    } else {
                        stmt
                    };
                    match n.kind() {
                        "let_statement" => {
                            if let Some(pattern) = n.child_by_field_name("pattern") {
                                let ptext = text(pattern, src);
                                if ptext == word && n.end_byte() <= at {
                                    let sc = enclosing_local_scope(n)
                                        .unwrap_or((scope.start_byte(), scope.end_byte()));
                                    if best.is_none_or(|(b, _)| b <= n.start_byte()) {
                                        best = Some((pattern.start_byte(), sc));
                                    }
                                }
                            }
                        }
                        "block_params" => {
                            for i in 0..n.child_count() as u32 {
                                if n.field_name_for_child(i) == Some("name")
                                    && n.child(i).is_some_and(|c| text(c, src) == word)
                                {
                                    let sc = enclosing_local_scope(n)
                                        .unwrap_or((scope.start_byte(), scope.end_byte()));
                                    let name_node = n.child(i).unwrap_or(n);
                                    best = Some((name_node.start_byte(), sc));
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            "for_expr" => {
                let body_has = scope
                    .child_by_field_name("body")
                    .is_some_and(|n| n.byte_range().contains(&at));
                if body_has
                    && scope
                        .child_by_field_name("pattern")
                        .is_some_and(|p| text(p, src) == word)
                {
                    let sc = enclosing_local_scope(scope)
                        .unwrap_or((scope.start_byte(), scope.end_byte()));
                    if best.is_none() {
                        let binding = scope
                            .child_by_field_name("pattern")
                            .map_or(scope.start_byte(), |p| p.start_byte());
                        best = Some((binding, sc));
                    }
                }
            }
            _ => {}
        }
    }
    best
}

fn symbol_target(
    files: &BTreeMap<PathBuf, SourceFile>,
    std: &Symbols,
    _file: &Path,
    src: &str,
    ident: Node,
    word: &str,
) -> Option<Target> {
    let mut target_parser = crate::syntax::parser();
    let target_tree = target_parser.parse(src, None)?;
    let root = target_tree.root_node();
    let at = ident.start_byte();
    let ns = namespace_at(root, src, at);
    let local = if is_local_declaration(ident, src, (ident.start_byte(), ident.end_byte())) {
        enclosing_local_scope(ident).map(|s| (ident.start_byte(), s))
    } else {
        find_local_binding(root, src, at, word)
    };
    if let Some((binding, (lo, hi))) = local {
        return Some(Target {
            name: word.to_owned(),
            key: None,
            namespace: ns,
            local_scope: Some((lo, hi)),
            local_binding: Some(binding),
            is_std: false,
        });
    }
    let decl_key = global_declaration(ident, src, ident);
    let candidates: Vec<(String, String)> = files
        .values()
        .flat_map(|sf| sf.symbols.iter())
        .filter(|(key, symbol)| {
            !symbol.private && key.rsplit('.').next().is_some_and(|n| n == word)
        })
        .map(|(key, symbol)| (key.clone(), symbol.namespace.clone()))
        .collect();
    let chosen = decl_key
        .map(|full| {
            if files.values().any(|f| f.symbols.contains_key(&full)) {
                full
            } else {
                qualify(&ns, &full)
            }
        })
        .or_else(|| {
            candidates
                .iter()
                .find(|(key, _)| {
                    key.rsplit('.').next() == Some(word)
                        && (key == &qualify(&ns, word) || key.ends_with(&format!(".{word}")))
                })
                .map(|(key, _)| key.clone())
        })
        .or_else(|| {
            let qualified = qualify(&ns, word);
            files
                .iter()
                .any(|(_, f)| f.symbols.contains_key(&qualified))
                .then_some(qualified)
        });
    let (path_prefix, _, _) = path_info(ident, src);
    let std_path = match &path_prefix {
        Some(prefix) if prefix.starts_with("std.") => Some(format!("{prefix}.{word}")),
        _ => None,
    };
    let is_std = chosen.is_none()
        && (std_path.as_ref().is_some_and(|p| std.contains_key(p))
            || (path_prefix.is_none() && std.keys().any(|k| k.rsplit('.').next() == Some(word))));
    let Some(key) = chosen else {
        return Some(Target {
            name: word.to_owned(),
            key: None,
            namespace: ns,
            local_scope: None,
            local_binding: None,
            is_std,
        });
    };
    let namespace = files
        .values()
        .find_map(|f| f.symbols.get(&key).map(|s| s.namespace.clone()))
        .unwrap_or(ns);
    let is_std = is_std || key.starts_with("std.");
    Some(Target {
        name: word.to_owned(),
        key: Some(key),
        namespace,
        local_scope: None,
        local_binding: None,
        is_std,
    })
}

fn identifier_nodes<'a>(root: Node<'a>) -> Vec<Node<'a>> {
    let mut nodes = Vec::new();
    fn walk<'a>(node: Node<'a>, out: &mut Vec<Node<'a>>) {
        if matches!(node.kind(), "identifier" | "raw_identifier") {
            out.push(node);
            return;
        }
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            walk(child, out);
        }
    }
    walk(root, &mut nodes);
    nodes
}

fn in_comment_or_string(node: Node) -> bool {
    for anc in ancestors(node) {
        if anc.kind() == "interpolation_expression" {
            return false;
        }
        if matches!(
            anc.kind(),
            "line_comment"
                | "doc_comment"
                | "string"
                | "string_content"
                | "block_string"
                | "raw_string"
                | "bytes_string"
                | "c_string"
        ) {
            return true;
        }
    }
    false
}

fn interpolation_names<'a>(root: Node<'a>) -> Vec<Node<'a>> {
    fn walk<'a>(node: Node<'a>, out: &mut Vec<Node<'a>>) {
        if node.kind() == "interpolation_name" {
            out.push(node);
            return;
        }
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            walk(child, out);
        }
    }
    let mut out = Vec::new();
    walk(root, &mut out);
    out
}

fn path_info(node: Node, src: &str) -> (Option<String>, bool, bool) {
    // Returns (qualifying prefix, is path, is property/field name).
    for anc in ancestors(node).skip(1) {
        if anc.kind() == "member_expr" {
            let is_prop = anc.child_by_field_name("property").is_some_and(|p| {
                p.start_byte() == node.start_byte() && p.end_byte() == node.end_byte()
            });
            return (None, false, is_prop);
        }
        if anc.kind() == "field_initializer" {
            let is_name = anc.child_by_field_name("name").is_some_and(|p| {
                p.start_byte() == node.start_byte() && p.end_byte() == node.end_byte()
            });
            return (None, false, is_name);
        }
        if anc.kind() == "implicit_variant" {
            return (None, true, false);
        }
        if matches!(anc.kind(), "path" | "type_path") {
            let full = text(anc, src);
            let mut prefix_parts = Vec::new();
            for part in full.split('.') {
                let part = part.trim();
                if part.is_empty() {
                    continue;
                }
                if part == text(node, src) {
                    let prefix = if prefix_parts.is_empty() {
                        None
                    } else {
                        Some(prefix_parts.join("."))
                    };
                    return (prefix, true, false);
                }
                prefix_parts.push(part.to_owned());
            }
            return (None, true, false);
        }
        if matches!(
            anc.kind(),
            "fn_item" | "struct_item" | "enum_item" | "test_item" | "source_file"
        ) {
            break;
        }
    }
    (None, false, false)
}

fn property_receiver_type(
    parser: &mut tree_sitter::Parser,
    src: &str,
    ident: Node,
    sources: Vec<&Symbols>,
) -> Option<String> {
    for anc in ancestors(ident).skip(1) {
        if anc.kind() == "member_expr" {
            let is_property = anc.child_by_field_name("property").is_some_and(|p| {
                p.start_byte() == ident.start_byte() && p.end_byte() == ident.end_byte()
            });
            if is_property {
                let object = anc.child_by_field_name("object")?;
                return query::infer_node_type(
                    parser,
                    src,
                    object.start_byte(),
                    object.end_byte(),
                    sources,
                );
            }
            return None;
        }
        if anc.kind() == "field_initializer" {
            let is_name = anc.child_by_field_name("name").is_some_and(|p| {
                p.start_byte() == ident.start_byte() && p.end_byte() == ident.end_byte()
            });
            if is_name {
                let ctor = anc.parent().filter(|p| p.kind() == "construct_expr")?;
                return query::infer_node_type(
                    parser,
                    src,
                    ctor.start_byte(),
                    ctor.end_byte(),
                    sources,
                );
            }
            return None;
        }
        if matches!(anc.kind(), "fn_item" | "test_item" | "source_file") {
            break;
        }
    }
    None
}

fn collect_occurrences(files: &BTreeMap<PathBuf, SourceFile>, target: &Target) -> Vec<Occurrence> {
    let mut out = Vec::new();
    let sources: Vec<&Symbols> = files.values().map(|f| &f.symbols).collect();
    let target_symbol = target
        .key
        .as_deref()
        .and_then(|key| files.values().find_map(|f| f.symbols.get(key)));
    let target_owner = target
        .key
        .as_deref()
        .and_then(|key| key.rsplit_once('.').map(|(owner, _)| owner.to_owned()));
    let matching_owners: std::collections::BTreeSet<String> = files
        .values()
        .flat_map(|f| f.symbols.iter())
        .filter(|(key, symbol)| {
            key.rsplit('.').next() == Some(target.name.as_str())
                && target_symbol.is_some_and(|t| t.kind == symbol.kind)
        })
        .filter_map(|(key, _)| key.rsplit_once('.').map(|(owner, _)| owner.to_owned()))
        .collect();
    let unique_owner = matching_owners.len() <= 1;
    for (path, sf) in files {
        let mut parser = crate::syntax::parser();
        let Some(tree) = parser.parse(&sf.text, None) else {
            continue;
        };
        let root = tree.root_node();
        let scope = target.local_scope;
        for ident in identifier_nodes(root) {
            if text(ident, &sf.text) != target.name || in_comment_or_string(ident) {
                continue;
            }
            let at = ident.start_byte();
            let in_scope = scope.is_none_or(|(lo, hi)| at >= lo && at < hi);
            if !in_scope {
                continue;
            }
            if target.local_scope.is_some() {
                let (_, _, is_property) = path_info(ident, &sf.text);
                if is_property {
                    continue;
                }
                let is_decl = is_local_declaration(ident, &sf.text, (at, ident.end_byte()));
                let binding = if is_decl {
                    Some(at)
                } else {
                    find_local_binding(root, &sf.text, at, &target.name).map(|(b, _)| b)
                };
                if binding != target.local_binding {
                    continue;
                }
            } else {
                let global_decl = global_declaration(ident, &sf.text, ident);
                let local_decl = is_local_declaration(ident, &sf.text, (at, ident.end_byte()));
                let (prefix, is_path, is_property) = path_info(ident, &sf.text);
                let file_ns = namespace_at(root, &sf.text, at);
                if global_decl.is_some() {
                    let key = global_decl.as_deref().map(|full| qualify(&file_ns, full));
                    if target.key.is_some() && key != target.key {
                        continue;
                    }
                    out.push(Occurrence {
                        file: path.clone(),
                        start: at,
                        end: ident.end_byte(),
                        is_declaration: true,
                    });
                    continue;
                }
                if !is_property
                    && (local_decl
                        || find_local_binding(root, &sf.text, at, &target.name).is_some())
                {
                    continue;
                }
                if is_property {
                    // A field/method occurrence is only valid when the target
                    // is a field or method/fn (never a bare struct/enum type).
                    if target_symbol.is_some_and(|s| {
                        matches!(
                            s.kind,
                            Kind::STRUCT | Kind::ENUM | Kind::INTERFACE | Kind::TYPE_PARAMETER
                        )
                    }) {
                        continue;
                    }
                    if let Some(owner) = target_owner.as_deref() {
                        let inferred =
                            property_receiver_type(&mut parser, &sf.text, ident, sources.clone());
                        let matches_owner = match inferred.as_deref() {
                            Some(ty) => ty == owner,
                            None => unique_owner,
                        };
                        if !matches_owner {
                            continue;
                        }
                    }
                } else if let Some(prefix) = prefix {
                    let qualified = format!("{prefix}.{}", target.name);
                    let key_matches = target.key.as_deref().is_some_and(|key| {
                        key == qualified || key == qualify(&file_ns, &qualified)
                    });
                    let ns = if target.namespace.is_empty() {
                        file_ns.clone()
                    } else {
                        target.namespace.clone()
                    };
                    let namespace_matches = prefix == ns
                        || prefix.starts_with(&format!("{ns}."))
                        || ns.starts_with(&format!("{prefix}."));
                    if !key_matches && !namespace_matches {
                        continue;
                    }
                } else if !is_path || (!target.namespace.is_empty() && file_ns != target.namespace)
                {
                    continue;
                }
            }
            out.push(Occurrence {
                file: path.clone(),
                start: at,
                end: ident.end_byte(),
                is_declaration: is_local_declaration(ident, &sf.text, (at, ident.end_byte()))
                    || (target.local_scope.is_none()
                        && global_declaration(ident, &sf.text, ident).is_some()),
            });
        }
        if target.local_scope.is_some() {
            for token in interpolation_names(root) {
                let raw = text(token, &sf.text);
                let Some(word) = raw.strip_prefix('$') else {
                    continue;
                };
                if word != target.name {
                    continue;
                }
                let start = token.start_byte() + 1;
                let in_scope = scope.is_none_or(|(lo, hi)| start >= lo && start < hi);
                if !in_scope {
                    continue;
                }
                let binding = find_local_binding(root, &sf.text, start, &target.name)
                    .map(|(binding, _)| binding);
                if binding != target.local_binding {
                    continue;
                }
                out.push(Occurrence {
                    file: path.clone(),
                    start,
                    end: token.end_byte(),
                    is_declaration: false,
                });
            }
        }
    }
    out.sort_by(|a, b| a.file.cmp(&b.file).then(a.start.cmp(&b.start)));
    out.dedup_by(|a, b| a.file == b.file && a.start == b.start);
    out
}

fn target_at(
    files: &BTreeMap<PathBuf, SourceFile>,
    std: &Symbols,
    file: &Path,
    src: &str,
    at: usize,
) -> Result<Option<(usize, usize, String, Target)>, String> {
    let Some((start, end, word)) = ident_at(src, at) else {
        return Ok(None);
    };
    let mut parser = crate::syntax::parser();
    let Some(tree) = parser.parse(src, None) else {
        return Ok(None);
    };
    let root = tree.root_node();
    let Some(ident) = root.descendant_for_byte_range(start, end) else {
        return Ok(None);
    };
    let ident = ancestors(ident)
        .find(|n| matches!(n.kind(), "identifier" | "raw_identifier"))
        .unwrap_or(ident);
    if in_comment_or_string(ident) {
        return Ok(None);
    }
    let Some(target) = symbol_target(files, std, file, src, ident, &word) else {
        return Ok(None);
    };
    Ok(Some((start, end, word, target)))
}

fn uri_for(path: &Path) -> Option<Url> {
    Url::from_file_path(path).ok()
}

pub fn references(
    _parser: &mut Parser,
    files: &BTreeMap<PathBuf, SourceFile>,
    std: &Symbols,
    file: &Path,
    src: &str,
    pos: Position,
    include_declaration: bool,
) -> Result<Value, String> {
    let Some(at) = offset(src, pos) else {
        return Ok(Value::Array(vec![]));
    };
    let Some((_, _, _, target)) = target_at(files, std, file, src, at)? else {
        return Ok(Value::Array(vec![]));
    };
    let occurrences = collect_occurrences(files, &target);
    let mut result = Vec::new();
    for occ in occurrences {
        if !include_declaration && occ.is_declaration {
            continue;
        }
        let Some(sf) = files.get(&occ.file) else {
            continue;
        };
        let Some(uri) = uri_for(&occ.file) else {
            continue;
        };
        result.push(json!({
            "uri": uri,
            "range": range(&sf.text, occ.start, occ.end),
        }));
    }
    Ok(Value::Array(result))
}

pub fn prepare_rename(
    files: &BTreeMap<PathBuf, SourceFile>,
    std: &Symbols,
    file: &Path,
    src: &str,
    pos: Position,
) -> Result<Value, String> {
    let Some(at) = offset(src, pos) else {
        return Ok(Value::Null);
    };
    let Some((start, end, word, target)) = target_at(files, std, file, src, at)? else {
        return Ok(Value::Null);
    };
    if target.is_std || target.key.as_deref().is_some_and(|k| k.starts_with("std.")) {
        return Err("Cannot rename a standard library symbol.".into());
    }
    Ok(json!({
        "range": range(src, start, end),
        "placeholder": word,
    }))
}

pub fn rename(
    files: &BTreeMap<PathBuf, SourceFile>,
    std: &Symbols,
    file: &Path,
    src: &str,
    pos: Position,
    new_name: &str,
) -> Result<Value, String> {
    if new_name.is_empty()
        || !new_name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        || !new_name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
        || matches!(
            new_name,
            "all"
                | "as"
                | "assert"
                | "break"
                | "bundle"
                | "catch"
                | "const"
                | "continue"
                | "default"
                | "defer"
                | "dyn"
                | "else"
                | "enum"
                | "errdefer"
                | "extern"
                | "fail"
                | "fails"
                | "false"
                | "fn"
                | "for"
                | "fork"
                | "from"
                | "if"
                | "impl"
                | "in"
                | "is"
                | "layer"
                | "let"
                | "linear"
                | "loop"
                | "match"
                | "move"
                | "mut"
                | "needs"
                | "priv"
                | "prop"
                | "provide"
                | "pub"
                | "quote"
                | "race"
                | "race_ok"
                | "return"
                | "scope"
                | "self"
                | "service"
                | "shareable"
                | "struct"
                | "test"
                | "trait"
                | "true"
                | "try"
                | "type"
                | "view"
                | "where"
                | "while"
                | "with_timeout"
        )
    {
        return Err("The new name must be a valid Blood identifier.".into());
    }
    let Some(at) = offset(src, pos) else {
        return Ok(Value::Null);
    };
    let Some((_, _, _, target)) = target_at(files, std, file, src, at)? else {
        return Ok(Value::Null);
    };
    if target.is_std || target.key.as_deref().is_some_and(|k| k.starts_with("std.")) {
        return Err("Cannot rename a standard library symbol.".into());
    }
    let occurrences = collect_occurrences(files, &target);
    if occurrences.is_empty() {
        return Err("No project occurrences found to rename.".into());
    }
    let mut changes: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for occ in occurrences {
        let Some(sf) = files.get(&occ.file) else {
            continue;
        };
        let Some(uri) = uri_for(&occ.file) else {
            continue;
        };
        changes.entry(uri.to_string()).or_default().push(json!({
            "range": range(&sf.text, occ.start, occ.end),
            "newText": new_name,
        }));
    }
    Ok(json!({ "changes": changes }))
}

pub fn code_actions(src: &str, uri: &Url, params: &Value) -> Value {
    let mut actions = Vec::new();
    let Some(diagnostics) = params
        .pointer("/context/diagnostics")
        .and_then(Value::as_array)
    else {
        return Value::Array(actions);
    };
    let mut handled: Vec<String> = Vec::new();
    for diag in diagnostics {
        let message = diag.get("message").and_then(Value::as_str).unwrap_or("");
        let services: Vec<&str> = message
            .split('`')
            .skip(1)
            .step_by(2)
            .filter(|s| {
                s.contains('.')
                    && s.chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_')
                    && !s.starts_with('.')
            })
            .collect();
        for service in services {
            if handled.iter().any(|s| s == service) {
                continue;
            }
            handled.push(service.to_owned());
            let Some(edit) = add_needs_edit(src, diag, service) else {
                continue;
            };
            actions.push(json!({
                "title": format!("Add `needs {{ {service} }}` to the enclosing function"),
                "kind": "quickfix",
                "diagnostics": [diag],
                "isPreferred": true,
                "edit": { "changes": { uri.to_string(): [edit] } },
            }));
        }
    }
    Value::Array(actions)
}

fn add_needs_edit(src: &str, diag: &Value, service: &str) -> Option<Value> {
    let at = diag.pointer("/range/start").and_then(|p| {
        offset(
            src,
            Position {
                line: p.get("line")?.as_u64()? as u32,
                character: p.get("character")?.as_u64()? as u32,
            },
        )
    })?;
    let mut parser = crate::syntax::parser();
    let tree = parser.parse(src, None)?;
    let root = tree.root_node();
    let leaf = root.descendant_for_byte_range(at, at.min(src.len()))?;
    let func = ancestors(leaf).find(|n| matches!(n.kind(), "fn_item" | "test_item"))?;
    if func.kind() == "test_item" {
        // Tests can provide services, but adding `needs` is not valid there.
        return None;
    }
    let needs = children(func).find(|n| n.kind() == "needs_clause");
    if let Some(needs) = needs {
        let list = children(needs).find(|n| n.kind() == "brace_list")?;
        if text(list, src).contains(service) {
            return None;
        }
        let close = list.end_byte().saturating_sub(1);
        let open = list.start_byte().saturating_add(1);
        if src
            .get(open..close)
            .is_some_and(|inner| inner.trim().is_empty())
        {
            return Some(json!({
                "range": range(src, open, close),
                "newText": format!(" {service} "),
            }));
        }
        let mut at = close;
        while at > open && src.as_bytes()[at - 1].is_ascii_whitespace() {
            at -= 1;
        }
        return Some(json!({
            "range": range(src, at, at),
            "newText": format!(", {service}"),
        }));
    }
    let body = func
        .child_by_field_name("body")
        .or_else(|| children(func).find(|n| n.kind() == "block"))?;
    // Clauses have a grammar order (`needs`, `fails`, ...): insert before the
    // first existing clause, or before the body when there are no clauses.
    let first_clause = children(func).find(|n| n.kind().ends_with("_clause"));
    let at = first_clause.map_or(body.start_byte(), |n| n.start_byte());
    let prefix = if at > 0 && !src.as_bytes()[at - 1].is_ascii_whitespace() {
        " "
    } else {
        ""
    };
    let suffix = if first_clause.is_some() { " " } else { "\n" };
    Some(json!({
        "range": range(src, at, at),
        "newText": format!("{prefix}needs {{ {service} }}{suffix}"),
    }))
}

pub fn semantic_tokens(
    src: &str,
    files: &BTreeMap<PathBuf, SourceFile>,
    file: &Path,
    files_symbols: &Symbols,
) -> Value {
    const TYPES: &[&str] = &[
        "namespace",
        "type",
        "struct",
        "enum",
        "interface",
        "typeParameter",
        "parameter",
        "variable",
        "property",
        "enumMember",
        "function",
        "method",
        "keyword",
    ];
    let mut parser = crate::syntax::parser();
    let Some(tree) = parser.parse(src, None) else {
        return json!({"data": []});
    };
    let root = tree.root_node();
    let index = LineIndex::new(src);
    let mut tokens: Vec<(u32, u32, u32, u32, u32)> = Vec::new();
    let add = |tokens: &mut Vec<_>, start: usize, end: usize, ty: &str, modifier: u32| {
        if start >= end {
            return;
        }
        let p = index.position(src, start);
        let len = src[start..end].encode_utf16().count() as u32;
        tokens.push((
            p.line,
            p.character,
            len,
            TYPES.iter().position(|&t| t == ty).unwrap_or(0) as u32,
            modifier,
        ));
    };
    for ident in identifier_nodes(root) {
        if in_comment_or_string(ident) {
            continue;
        }
        let word = text(ident, src);
        let local_decl = is_local_declaration(ident, src, (ident.start_byte(), ident.end_byte()));
        if local_decl {
            let is_param = ancestors(ident)
                .any(|n| matches!(n.kind(), "parameter" | "closure_parameter" | "block_params"));
            add(
                &mut tokens,
                ident.start_byte(),
                ident.end_byte(),
                if is_param { "parameter" } else { "variable" },
                1,
            );
            continue;
        }
        if let Some(full) = global_declaration(ident, src, ident) {
            let item = ancestors(ident).find(|n| {
                matches!(
                    n.kind(),
                    "fn_item"
                        | "struct_item"
                        | "enum_item"
                        | "service_item"
                        | "trait_item"
                        | "layer_item"
                        | "bundle_item"
                        | "const_item"
                        | "type_item"
                        | "field"
                        | "variant"
                )
            });
            let ty = match item.map(|n| n.kind()) {
                Some("fn_item") => "function",
                Some("struct_item") => "struct",
                Some("enum_item") => "enum",
                Some("service_item" | "trait_item") => "interface",
                Some("layer_item" | "bundle_item") => "namespace",
                Some("field") => "property",
                Some("variant") => "enumMember",
                Some("type_item") => "typeParameter",
                _ => "variable",
            };
            let _ = full;
            add(&mut tokens, ident.start_byte(), ident.end_byte(), ty, 1);
            continue;
        }
        let ns = namespace_at(root, src, ident.start_byte());
        if let Some((binding, _)) = find_local_binding(root, src, ident.start_byte(), word) {
            let is_param = root
                .descendant_for_byte_range(binding, binding + word.len())
                .is_some_and(|n| {
                    ancestors(n).any(|a| {
                        matches!(a.kind(), "parameter" | "closure_parameter" | "block_params")
                    })
                });
            add(
                &mut tokens,
                ident.start_byte(),
                ident.end_byte(),
                if is_param { "parameter" } else { "variable" },
                0,
            );
            continue;
        }
        let (prefix, is_path, is_property) = path_info(ident, src);
        let key = if let Some(prefix) = prefix {
            format!("{prefix}.{word}")
        } else {
            qualify(&ns, word)
        };
        let sym = files_symbols
            .get(&key)
            .or_else(|| files.get(file).and_then(|f| f.symbols.get(&key)));
        let ty = if is_property {
            if files_symbols
                .get(&key)
                .is_some_and(|s| s.kind == Kind::FUNCTION)
            {
                "method"
            } else {
                "property"
            }
        } else if let Some(sym) = sym {
            match sym.kind {
                Kind::FUNCTION => {
                    if sym.receiver.is_empty() {
                        "function"
                    } else {
                        "method"
                    }
                }
                Kind::STRUCT => "struct",
                Kind::ENUM => "enum",
                Kind::INTERFACE => "interface",
                Kind::MODULE => "namespace",
                Kind::TYPE_PARAMETER => "typeParameter",
                Kind::ENUM_MEMBER => "enumMember",
                Kind::CONSTANT => "variable",
                _ => "variable",
            }
        } else if is_path {
            if word.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
                "type"
            } else {
                "namespace"
            }
        } else {
            "variable"
        };
        let modifier = if key.starts_with("std.") { 2 } else { 0 };
        add(
            &mut tokens,
            ident.start_byte(),
            ident.end_byte(),
            ty,
            modifier,
        );
    }
    tokens.sort_by_key(|t| (t.0, t.1));
    tokens.dedup_by_key(|t| (t.0, t.1));
    let mut data: Vec<u32> = Vec::with_capacity(tokens.len() * 5);
    let mut prev_line = 0;
    let mut prev_char = 0;
    for (line, char, len, ty, mods) in tokens {
        let delta_line = line - prev_line;
        let delta_start = if delta_line == 0 {
            char - prev_char
        } else {
            char
        };
        data.extend([delta_line, delta_start, len, ty, mods]);
        prev_line = line;
        prev_char = char;
    }
    json!({"data": data})
}

pub fn code_lenses(
    src: &str,
    uri: &Url,
    _files: &BTreeMap<PathBuf, SourceFile>,
    file: &Path,
) -> Value {
    let mut parser = crate::syntax::parser();
    let Some(tree) = parser.parse(src, None) else {
        return Value::Array(vec![]);
    };
    let root = tree.root_node();
    let mut lenses = Vec::new();
    fn walk(node: Node, src: &str, uri: &Url, file: &Path, out: &mut Vec<Value>) {
        if node.kind() == "test_item" {
            if let Some(name_node) = node.child_by_field_name("name") {
                let raw = text(name_node, src);
                let title = raw.trim_matches('"');
                let line = position(src, name_node.start_byte()).line;
                out.push(json!({
                    "range": range(src, node.start_byte(), node.end_byte()),
                    "command": {
                        "title": format!("Run test: {title}"),
                        "command": "blood.runTest",
                        "arguments": [{"uri": uri.to_string(), "file": file.to_string_lossy(), "name": title, "line": line}],
                    },
                }));
            }
        }
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            walk(child, src, uri, file, out);
        }
    }
    walk(root, src, uri, file, &mut lenses);
    Value::Array(lenses)
}

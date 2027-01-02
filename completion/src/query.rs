use crate::{
    index::{qualify, Symbol, Symbols},
    syntax::{ancestors, children, field, namespace, text},
};
use lsp_types::{CompletionItemKind as Kind, Position};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use tree_sitter::{Node, Parser};

fn offset(src: &str, pos: Position) -> Option<usize> {
    let start = if pos.line == 0 {
        0
    } else {
        src.match_indices('\n').nth(pos.line as usize - 1)?.0 + 1
    };
    let mut remaining = pos.character as usize;
    let mut at = start;
    for c in src[start..].split('\n').next()?.chars() {
        if remaining == 0 {
            break;
        }
        remaining = remaining.checked_sub(c.len_utf16())?;
        at += c.len_utf8();
    }
    (remaining == 0).then_some(at)
}

fn ident(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

struct Query<'a> {
    src: &'a str,
    ns: String,
    sources: Vec<&'a Symbols>,
    locals: BTreeMap<String, String>,
    raw_locals: BTreeMap<String, String>,
}

impl<'a> Query<'a> {
    fn lookup(&self, path: &str) -> Option<&'a Symbol> {
        self.sources
            .iter()
            .find_map(|s| s.get(path))
            .filter(|s| !s.private || self.ns == s.namespace)
    }

    fn resolve(&self, ns: &str, name: &str) -> String {
        let raw = name
            .trim()
            .trim_start_matches("view ")
            .split('<')
            .next()
            .unwrap()
            .trim();
        if raw.is_empty() {
            return String::new();
        }
        let first = raw.split('.').next().unwrap();
        if self.lookup(&qualify(ns, first)).is_some() {
            return qualify(ns, raw);
        }
        if self
            .lookup(&format!("std.{first}"))
            .is_some_and(|s| s.prelude)
        {
            return format!("std.{raw}");
        }
        raw.to_owned()
    }

    fn result(&self, symbol: &Symbol) -> String {
        self.resolve(&symbol.namespace, &symbol.ty)
    }

    fn member_owner(ty: &str) -> &str {
        match ty {
            "str" => "std.text",
            "buf" => "std.buf",
            "u8" => "std.u8",
            "u16" => "std.u16",
            "u32" => "std.u32",
            "u64" => "std.u64",
            "i8" => "std.i8",
            "i16" => "std.i16",
            "i32" => "std.i32",
            "i64" => "std.i64",
            "f16" => "std.f16",
            "f32" => "std.f32",
            "f64" => "std.f64",
            "bool" => "std.bool",
            _ => ty,
        }
    }

    fn path_type(&self, path: &str) -> Option<String> {
        let mut parts = path.split('.');
        let first = parts.next()?;
        if let Some(mut ty) = self.locals.get(first).cloned() {
            for part in parts {
                if ty.is_empty() {
                    return Some(ty);
                }
                let key = qualify(Self::member_owner(&ty), part);
                ty = self
                    .lookup(&key)
                    .map_or_else(String::new, |s| self.result(s));
            }
            return Some(ty);
        }
        let key = self.resolve(&self.ns, path);
        self.lookup(&key)
            .filter(|s| s.kind == Kind::CONSTANT)
            .map(|s| self.result(s))
    }

    fn function(&self, callee: Node) -> Option<(&'a Symbol, bool)> {
        let name = text(callee, self.src);
        if let Some((base, method)) = name.rsplit_once('.') {
            let ty = callee
                .child_by_field_name("object")
                .map(|n| self.infer(n))
                .filter(|t| !t.is_empty())
                .or_else(|| self.path_type(base));
            if let Some(ty) = ty {
                return Some((
                    self.lookup(&qualify(Self::member_owner(&ty), method))?,
                    true,
                ));
            }
        }
        let key = self.resolve(&self.ns, name);
        self.lookup(&key)
            .or_else(|| self.lookup(&qualify(&self.ns, name)))
            .map(|s| (s, false))
    }

    fn infer(&self, node: Node) -> String {
        let value = text(node, self.src);
        match node.kind() {
            "primary" | "question_expr" | "tuple_expr" | "catch_expr" => node
                .named_child(0)
                .map(|n| self.infer(n))
                .unwrap_or_default(),
            "string" | "raw_string" | "block_string" => "str".into(),
            "boolean" => "bool".into(),
            "number" => {
                let suffix =
                    value.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.' || c == '_');
                if !suffix.is_empty() {
                    suffix.into()
                } else if value.contains('.') {
                    "f64".into()
                } else {
                    "i64".into()
                }
            }
            "list_expr" => "std.Vec".into(),
            "construct_expr" => self.resolve(&self.ns, value.split('{').next().unwrap()),
            "call_expr" | "generic_call_expr" => node
                .child_by_field_name("function")
                .and_then(|n| self.function(n))
                .map(|(s, _)| self.result(s))
                .unwrap_or_default(),
            "member_expr" => {
                let base = node
                    .child_by_field_name("object")
                    .map(|n| self.infer(n))
                    .unwrap_or_default();
                self.lookup(&qualify(&base, field(node, "property", self.src)))
                    .map(|s| self.result(s))
                    .unwrap_or_default()
            }
            _ => self.path_type(value).unwrap_or_default(),
        }
    }

    fn generic_element(&self, raw: &str) -> String {
        let Some(start) = raw.find('<') else {
            return String::new();
        };
        let Some(end) = raw.rfind('>') else {
            return String::new();
        };
        if end <= start + 1 {
            return String::new();
        }
        let mut depth = 0i32;
        let mut split = None;
        for (i, c) in raw[start + 1..end].char_indices() {
            match c {
                '<' | '(' | '[' => depth += 1,
                '>' | ')' | ']' => depth -= 1,
                ',' if depth == 0 => {
                    split = Some(start + 1 + i);
                    break;
                }
                _ => {}
            }
        }
        let arg = raw[start + 1..split.unwrap_or(end)].trim();
        if arg.is_empty() {
            String::new()
        } else {
            self.resolve(&self.ns, arg)
        }
    }

    fn iterable_element(&mut self, iterable: Node) -> String {
        let value = text(iterable, self.src).trim();
        if value.chars().all(|c| ident(c) || c == '.') {
            if let Some(raw) = self.raw_locals.get(value) {
                let ty = self.generic_element(raw);
                if !ty.is_empty() {
                    return ty;
                }
            }
            if let Some(ty) = self.locals.get(value) {
                if !ty.is_empty() {
                    return ty.clone();
                }
            }
        }
        if iterable.kind() == "list_expr" {
            if let Some(first) = children(iterable).find(|n| n.kind() != "spread") {
                return self.infer(first);
            }
        }
        for sep in ["..=", ".."] {
            if let Some((_, right)) = value.split_once(sep) {
                let right = right.trim();
                if let Some(ty) = self.locals.get(right) {
                    if !ty.is_empty() {
                        return ty.clone();
                    }
                }
                if let Some(raw) = self.raw_locals.get(right) {
                    if !raw.is_empty() {
                        return raw.clone();
                    }
                }
                let suffix = right.trim_start_matches(|c: char| c.is_ascii_digit() || c == '_');
                if !suffix.is_empty() && suffix.chars().all(|c| c.is_ascii_alphanumeric()) {
                    return suffix.to_owned();
                }
                return "u64".to_owned();
            }
        }
        String::new()
    }

    fn bind(&mut self, n: Node) {
        if n.kind() == "for_expr" {
            let name = field(n, "pattern", self.src);
            if name.is_empty() || !name.chars().all(ident) || name == "_" {
                return;
            }
            let ty = n
                .child_by_field_name("iterable")
                .map(|it| self.iterable_element(it))
                .unwrap_or_default();
            self.locals.insert(name.into(), ty);
            return;
        }
        let name = if n.child_by_field_name("pattern").is_some() {
            field(n, "pattern", self.src)
        } else {
            field(n, "name", self.src)
        };
        if name.is_empty() || !name.chars().all(ident) || name == "_" {
            return;
        }
        let raw = n
            .child_by_field_name("type")
            .map(|t| text(t, self.src).to_owned());
        let ty = if let Some(t) = n.child_by_field_name("type") {
            self.resolve(&self.ns, text(t, self.src))
        } else if let Some(v) = n.child_by_field_name("value") {
            self.infer(v)
        } else {
            String::new()
        };
        if let Some(raw) = raw {
            self.raw_locals.insert(name.into(), raw);
        }
        self.locals.insert(name.into(), ty);
    }

    fn scopes(&mut self, chain: &[Node], at: usize) {
        for &scope in chain.iter().rev() {
            match scope.kind() {
                "fn_item" | "test_item" | "closure" => {
                    for n in children(scope).filter(|n| n.start_byte() < at) {
                        if n.kind() == "parameters" {
                            for p in children(n)
                                .filter(|p| p.kind() == "parameter" && p.end_byte() <= at)
                            {
                                self.bind(p);
                            }
                        } else if n.kind() == "closure_parameter" {
                            self.bind(n);
                        }
                    }
                }
                "for_expr"
                    if scope
                        .child_by_field_name("body")
                        .is_some_and(|n| n.byte_range().contains(&at)) =>
                {
                    self.bind(scope)
                }
                "block" => {
                    for stmt in children(scope).take_while(|n| n.end_byte() <= at) {
                        if stmt.kind() == "block_params" {
                            for i in 0..stmt.child_count() as u32 {
                                if stmt.field_name_for_child(i) != Some("name") {
                                    continue;
                                }
                                let Some(name) = stmt.child(i) else { continue };
                                let ty = name
                                    .next_named_sibling()
                                    .filter(|n| !n.kind().ends_with("identifier"))
                                    .map(|n| self.resolve(&self.ns, text(n, self.src)))
                                    .unwrap_or_default();
                                self.locals.insert(text(name, self.src).into(), ty);
                            }
                        }
                        let n = if stmt.kind() == "statement" {
                            stmt.named_child(0).unwrap_or(stmt)
                        } else {
                            stmt
                        };
                        if n.kind() == "let_statement" {
                            self.bind(n);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn signature(&self, chain: &[Node], at: usize) -> Option<Value> {
        let call = chain
            .iter()
            .find(|n| matches!(n.kind(), "call_expr" | "generic_call_expr"))?;
        let (symbol, method) = self.function(call.child_by_field_name("function")?)?;
        let active = children(*call)
            .filter(|n| n.kind() == "argument" && n.end_byte() < at)
            .count();
        let mut label = symbol.signature.clone();
        let parameters: Vec<_> = symbol
            .params
            .iter()
            .skip(usize::from(method))
            .map(|p| json!({"label":p}))
            .collect();
        if method {
            let start = label.find('(')? + 1;
            let tail = label[start..]
                .strip_prefix(symbol.params.first()?.as_str())?
                .trim_start_matches([',', ' ']);
            label.replace_range(start..label.len() - tail.len(), "");
        }
        Some(json!({"activeSignature":0,"activeParameter":active,
            "signatures":[{"label":label,"documentation":symbol.docs,"parameters":parameters}]}))
    }
}

pub fn answer(
    parser: &mut Parser,
    src: &str,
    pos: Position,
    sources: Vec<&Symbols>,
    signature: bool,
) -> Option<Value> {
    let at = offset(src, pos)?;
    let before = &src[..at];
    let start = before.trim_end_matches(ident).len();
    let prefix = &src[start..at];
    // Give the parser a valid final identifier even immediately after a dot.
    let mut buffer = src.to_owned();
    buffer.insert_str(at, "__blood_cursor");
    let tree = parser.parse(&buffer, None)?;
    let root = tree.root_node();
    let leaf = root.descendant_for_byte_range(at, at + 1)?;
    let chain: Vec<_> = ancestors(leaf).collect();
    let in_interpolation = chain.iter().any(|n| n.kind() == "interpolation_expression");
    if !in_interpolation
        && chain.iter().any(|n| {
            matches!(
                n.kind(),
                "line_comment"
                    | "doc_comment"
                    | "string"
                    | "string_content"
                    | "block_string"
                    | "raw_string"
                    | "bytes_string"
                    | "c_string"
            )
        })
    {
        return None;
    }
    // Unclosed strings can be recovered as an ERROR followed by a normal path.
    if !in_interpolation
        && before
            .rsplit('\n')
            .next()?
            .chars()
            .fold((false, false), |(quoted, escape), c| {
                (quoted ^ (c == '"' && !escape), c == '\\' && !escape)
            })
            .0
    {
        return None;
    }
    let ns = children(root)
        .take_while(|n| n.start_byte() < at)
        .filter(|n| n.kind() == "namespace_item")
        .last()
        .map(|n| namespace(n, &buffer))
        .unwrap_or_default();
    let mut query = Query {
        ns,
        src: &buffer,
        sources,
        locals: BTreeMap::new(),
        raw_locals: BTreeMap::new(),
    };
    query.scopes(&chain, at);
    if signature {
        return query.signature(&chain, at);
    }
    let dot = src[..start].trim_end().strip_suffix('.');
    let path = dot
        .map(|s| {
            s.trim_end()
                .rsplit(|c| !ident(c) && c != '.')
                .next()
                .unwrap()
        })
        .unwrap_or("");
    let ty = dot.and_then(|_| {
        chain
            .iter()
            .find(|n| {
                n.kind() == "member_expr"
                    && n.child_by_field_name("property")
                        .is_some_and(|p| p.byte_range().contains(&at))
            })
            .and_then(|n| n.child_by_field_name("object"))
            .map(|n| query.infer(n))
            .filter(|s| !s.is_empty())
            .or_else(|| query.path_type(path))
    });
    let initializer = chain
        .iter()
        .find(|n| {
            n.kind() == "field_initializer"
                && n.child_by_field_name("name")
                    .is_some_and(|name| name.byte_range().contains(&at))
        })
        .and_then(|n| n.parent())
        .filter(|n| n.kind() == "construct_expr");
    let base = match ty.as_deref() {
        Some("") => return Some(json!([])),
        Some(t) => Query::member_owner(t).to_owned(),
        None if initializer.is_some() => query.infer(initializer?),
        None if dot.is_some() && path.is_empty() => return Some(json!([])),
        None => query.resolve(&query.ns, path),
    };
    let in_needs = chain.iter().any(|n| n.kind() == "needs_clause");
    let type_only = in_needs
        || chain
            .iter()
            .any(|n| matches!(n.kind(), "type_path" | "fails_clause" | "type_arguments"));
    let mut items = BTreeMap::new();
    let matches = |name: &str| name.starts_with(prefix) && !name.contains("__blood_cursor");
    if dot.is_none() && !type_only && initializer.is_none() {
        for (name, ty) in &query.locals {
            if matches(name) {
                items.insert(name.clone(),json!({"label":name,"kind":Kind::VARIABLE,"detail":ty,"sortText":format!("0{name}")}));
            }
        }
    }
    let qualified = dot.is_some() || initializer.is_some();
    let parent = if qualified {
        format!("{base}.")
    } else if !query.ns.is_empty() {
        format!("{}.", query.ns)
    } else {
        String::new()
    };
    let lower = if qualified {
        format!("{parent}{prefix}")
    } else {
        String::new()
    };
    for (source_index, source) in query.sources.iter().enumerate() {
        for (full, s) in source
            .range(lower.clone()..)
            .take_while(|(name, _)| name.starts_with(&lower))
        {
            if s.private
                && (s.namespace != query.ns
                    || (full.contains('.')
                        && s.kind == Kind::FUNCTION
                        && source_index != 0
                        && full.rsplit_once('.').unwrap().0 != query.ns))
            {
                continue;
            }
            let relative = if let Some(child) = full.strip_prefix(&parent) {
                child
            } else if !qualified && s.prelude {
                full.rsplit('.').next().unwrap()
            } else if !qualified {
                full.as_str()
            } else {
                continue;
            };
            let name = relative.split('.').next().unwrap();
            if !matches(name) || name.is_empty() {
                continue;
            }
            if relative.contains('.') {
                if ty.is_none()
                    && initializer.is_none()
                    && !items.contains_key(name)
                    && query.lookup(&qualify(&base, name)).is_none()
                {
                    items.entry(name.into()).or_insert_with(
                        || json!({"label":name,"kind":Kind::MODULE,"detail":"namespace"}),
                    );
                }
                continue;
            }
            if let Some(literal) = initializer {
                if s.kind != Kind::FIELD
                    || children(literal).any(|n| {
                        n.kind() == "field_initializer" && field(n, "name", &buffer) == name
                    })
                {
                    continue;
                }
            } else if ty.is_none() && s.kind == Kind::FIELD {
                continue;
            }
            if in_needs && !s.service {
                continue;
            }
            if type_only
                && !matches!(
                    s.kind,
                    Kind::STRUCT
                        | Kind::ENUM
                        | Kind::TYPE_PARAMETER
                        | Kind::INTERFACE
                        | Kind::MODULE
                )
            {
                continue;
            }
            let mut kind = s.kind;
            if let Some(ty) = ty.as_ref() {
                if s.kind == Kind::FUNCTION && query.resolve(&s.namespace, &s.receiver) == *ty {
                    kind = Kind::METHOD;
                } else if s.kind != Kind::FIELD {
                    continue;
                }
            }
            let doc = format!("```blood\n{}\n```\n\n{}", s.signature, s.docs);
            let mut item = json!({"label":name,"kind":kind,"detail":s.signature,"documentation":{"kind":"markdown","value":doc}});
            if matches!(kind, Kind::FUNCTION | Kind::METHOD) {
                item["insertText"] = json!(format!("{name}($0)"));
                item["insertTextFormat"] = json!(2);
            }
            let item = item;
            if items
                .get(name)
                .is_none_or(|old| old["detail"] == "namespace")
            {
                items.insert(name.into(), item);
            }
        }
    }
    if !qualified && !in_needs {
        let words = if type_only {
            &[
                "str", "bool", "u8", "u16", "u32", "u64", "i8", "i16", "i32", "i64", "f32", "f64",
            ][..]
        } else if chain.iter().any(|n| n.kind() == "block") {
            &[
                "let",
                "if",
                "else",
                "for",
                "while",
                "loop",
                "match",
                "return",
                "break",
                "continue",
                "recur",
                "region",
                "true",
                "false",
                "assert",
                "fail",
                "try",
                "catch",
                "provide",
                "scope",
                "fork",
                "all",
                "race",
                "race_ok",
                "with_timeout",
                "quote",
                "defer",
                "errdefer",
                "mut",
                "move",
                "view",
                "is",
                "as",
                "in",
                "from",
                "self",
                "Self",
                "dyn",
            ][..]
        } else {
            &[
                "namespace",
                "pub",
                "priv",
                "fn",
                "struct",
                "enum",
                "service",
                "test",
                "needs",
                "fails",
                "const",
                "prop",
                "trait",
                "impl",
                "type",
                "extern",
                "layer",
                "bundle",
                "shareable",
                "linear",
                "default",
                "view",
                "requires",
                "ensures",
                "where",
                "from",
            ][..]
        };
        for &name in words {
            if matches(name) {
                items
                    .entry(name.into())
                    .or_insert_with(|| json!({"label":name,"kind":Kind::KEYWORD}));
            }
        }
    }
    Some(Value::Array(items.into_values().collect()))
}

fn walk(node: Node, visit: &mut impl FnMut(Node)) {
    visit(node);
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        walk(child, visit);
    }
}

fn query_at<'a>(src: &'a str, sources: Vec<&'a Symbols>, node: Node) -> Query<'a> {
    let ns = ancestors(node)
        .last()
        .map(|root| {
            children(root)
                .take_while(|n| n.start_byte() < node.start_byte())
                .filter(|n| n.kind() == "namespace_item")
                .last()
                .map(|n| namespace(n, src))
                .unwrap_or_default()
        })
        .unwrap_or_default();
    let mut query = Query {
        ns,
        src,
        sources,
        locals: BTreeMap::new(),
        raw_locals: BTreeMap::new(),
    };
    let chain: Vec<_> = ancestors(node).collect();
    query.scopes(&chain, node.start_byte());
    query
}

/// Infers the type of the expression/node covering `[start, end]` in `src`.
pub fn infer_node_type(
    parser: &mut Parser,
    src: &str,
    start: usize,
    end: usize,
    sources: Vec<&Symbols>,
) -> Option<String> {
    let tree = parser.parse(src, None)?;
    let node = tree.root_node().descendant_for_byte_range(start, end)?;
    let query = query_at(src, sources, node);
    let ty = query.infer(node);
    (!ty.is_empty()).then_some(ty)
}

fn valid_ident(text: &str) -> bool {
    let mut chars = text.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        && text != "_"
}

/// Type hints for unannotated `let` bindings and parameter labels for resolved
/// calls. Hints are inferred from the same declarations used by completion.
pub fn inlay_hints(parser: &mut Parser, src: &str, sources: Vec<&Symbols>) -> Vec<Value> {
    let Some(tree) = parser.parse(src, None) else {
        return Vec::new();
    };
    let mut hints = Vec::new();
    let mut seen = std::collections::HashSet::<(u32, u32)>::new();
    walk(tree.root_node(), &mut |node| match node.kind() {
        "let_statement" => {
            if node.child_by_field_name("type").is_some() {
                return;
            }
            let (Some(pattern), Some(value)) = (
                node.child_by_field_name("pattern"),
                node.child_by_field_name("value"),
            ) else {
                return;
            };
            let name = text(pattern, src);
            if !valid_ident(name) {
                return;
            }
            let query = query_at(src, sources.clone(), pattern);
            let ty = query.infer(value);
            if ty.is_empty() || ty.contains(' ') {
                return;
            }
            let display = ty.strip_prefix(&format!("{}.", query.ns)).unwrap_or(&ty);
            let pos = crate::syntax::position(src, pattern.end_byte());
            if seen.insert((pos.line, pos.character)) {
                hints.push(json!({
                    "position": pos,
                    "label": format!(": {display}"),
                    "kind": 1, // Type
                }));
            }
        }
        "call_expr" | "generic_call_expr" => {
            let Some(callee) = node.child_by_field_name("function") else {
                return;
            };
            let query = query_at(src, sources.clone(), callee);
            let Some((symbol, method)) = query.function(callee) else {
                return;
            };
            let args: Vec<_> = children(node).filter(|n| n.kind() == "argument").collect();
            for (index, arg) in args.into_iter().enumerate() {
                let param = symbol.params.get(index + usize::from(method));
                let Some(param) = param else { continue };
                let name = param
                    .split(':')
                    .next()
                    .unwrap_or("")
                    .split_whitespace()
                    .last()
                    .unwrap_or("");
                if !valid_ident(name) {
                    continue;
                }
                let pos = crate::syntax::position(src, arg.start_byte());
                if seen.insert((pos.line, pos.character)) {
                    hints.push(json!({
                        "position": pos,
                        "label": format!("{name}:"),
                        "kind": 2, // Parameter
                        "paddingRight": true,
                    }));
                }
            }
        }
        _ => {}
    });
    hints
}

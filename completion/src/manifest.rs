//! Completion for Blood manifests (`package.blood`, `workspace.blood`).
//!
//! Manifests are plain Blood data: one `Package { .. }` or `Workspace { .. }`
//! literal read with the compiler's lexer and no item grammar. That is a small
//! enough language to scan without a syntax tree: this module tokenizes the
//! text up to the cursor, tracks the stack of constructor and list literals,
//! and answers field names, constructor names and enum words from the schema
//! the compiler enforces (`compiler/drive_core/workspace/manifest/parse.blood`).

use lsp_types::CompletionItemKind as Kind;
use serde_json::{json, Value};
use std::path::Path;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Ctor {
    Package,
    Workspace,
    Dep,
    Grant,
    Ffi,
    Windows,
    Batch,
    Archive,
    Link,
    LinkSection,
    DepPath,
    DepGit,
    GrantGit,
    Unknown,
}

impl Ctor {
    fn display(self) -> &'static str {
        match self {
            Ctor::Package => "Package",
            Ctor::Workspace => "Workspace",
            Ctor::Dep => "Dep",
            Ctor::Grant => "Grant",
            Ctor::Ffi => "Ffi",
            Ctor::Windows => "Windows",
            Ctor::Batch => "Batch",
            Ctor::Archive => "Archive",
            Ctor::Link | Ctor::LinkSection => "Link",
            Ctor::DepPath => ".Path",
            Ctor::DepGit | Ctor::GrantGit => ".Git",
            Ctor::Unknown => "",
        }
    }

    fn doc(self) -> &'static str {
        match self {
            Ctor::Package => "Package manifest. Only `name` is required.",
            Ctor::Workspace => "Workspace manifest. `members` is required.",
            Ctor::Dep => "One dependency edge.",
            Ctor::Grant => "Approval of a transitive dependency's authority.",
            Ctor::Ffi => "FFI symbols, pinned native archives and Link inputs.",
            Ctor::Windows => "Windows PE icon and VERSIONINFO strings.",
            Ctor::Batch => "One load batch: name, marks and file pathspecs.",
            Ctor::Archive => "One pinned native archive (`target`, `url`, `sha256`).",
            Ctor::Link => "Native link inputs: C sources, libs and flags.",
            Ctor::LinkSection => "Per-OS native link inputs (no `target` field).",
            Ctor::DepPath => "Local path dependency: `.Path { path: \"...\" }`.",
            Ctor::DepGit => {
                "Git dependency: `.Git { url: \"...\", rev | tag | branch, path? }`."
            }
            Ctor::GrantGit => "Git grant: `.Git { url: \"...\", path? }`.",
            Ctor::Unknown => "",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Ty {
    Str,
    Bool,
    Trust,
    Caps,
    Marks,
    Strs,
    DepSource,
    GrantSource,
    Ctor(Ctor),
    List(Ctor),
}

struct Field {
    name: &'static str,
    ty: Ty,
    required: bool,
    doc: &'static str,
}

const fn f(name: &'static str, ty: Ty, required: bool, doc: &'static str) -> Field {
    Field {
        name,
        ty,
        required,
        doc,
    }
}

const CAP_WORDS: &[(&str, &str)] = &[
    ("Fs", "Filesystem access"),
    ("Net", "Network access"),
    ("Process", "Spawn and control processes"),
    ("Env", "Environment variables"),
    ("Stdio", "Standard input and output"),
    ("Tty", "Terminal control"),
    ("Clock", "Wall and monotonic clocks"),
    ("Random", "Random number sources"),
    ("Db", "Database service"),
    ("Scheduler", "Task scheduler"),
];

const TRUST_WORDS: &[(&str, &str)] = &[
    ("User", "Ordinary user package (default)"),
    ("Compiler", "Compiler-provided package"),
    ("Std", "Standard library package"),
];

const MARK_WORDS: &[(&str, &str)] = &[
    ("Early", "Build early"),
    ("Group", "Routine batch"),
    ("Leaf", "Leaf batch"),
    ("Test", "Only loaded for test-bearing loads"),
];

const DEP_SOURCE_WORDS: &[(&str, &str)] = &[
    ("Workspace", "A workspace member by name (default)"),
    ("Blood", "Official Blood package pinned to the compiler release"),
    ("Path", "Local path: `.Path { path: \"../shared\" }`"),
    (
        "Git",
        "Git remote: `.Git { url, rev | tag | branch, version?, hash?, path? }`",
    ),
];

const GRANT_SOURCE_WORDS: &[(&str, &str)] = &[
    ("Blood", "Official Blood package"),
    ("Git", "Git remote: `.Git { url, path? }`"),
];

const PACKAGE_FIELDS: &[Field] = &[
    f(
        "name",
        Ty::Str,
        true,
        "Package name: at most 128 ASCII letters, digits, `_`, `-`, `.`.",
    ),
    f(
        "trust",
        Ty::Trust,
        false,
        "Trust claim only the root workspace vouches for (default `.User`).",
    ),
    f(
        "version",
        Ty::Str,
        false,
        "SemVer version (default `0.1.0`); the Windows PE VERSIONINFO uses it.",
    ),
    f(
        "src",
        Ty::Str,
        false,
        "Source directory relative to this package's directory.",
    ),
    f(
        "entry",
        Ty::Str,
        false,
        "Default program entry for `blood run`, e.g. `\"app.main\"`.",
    ),
    f(
        "caps",
        Ty::Caps,
        false,
        "Host capabilities the package may use. `[]` pins a pure ceiling; omitted derives authority from `needs`.",
    ),
    f(
        "test_caps",
        Ty::Caps,
        false,
        "Extra host capabilities available to tests.",
    ),
    f(
        "ffi",
        Ty::Ctor(Ctor::Ffi),
        false,
        "FFI symbol allowlist and native link inputs (`.None` disables).",
    ),
    f(
        "windows",
        Ty::Ctor(Ctor::Windows),
        false,
        "Windows PE icon and VERSIONINFO strings.",
    ),
    f(
        "batches",
        Ty::List(Ctor::Batch),
        false,
        "Load batches for grouping test and source files.",
    ),
    f(
        "unloaded",
        Ty::Strs,
        false,
        "Source paths that are not loaded.",
    ),
    f("deps", Ty::List(Ctor::Dep), false, "Dependencies."),
    f(
        "test_deps",
        Ty::List(Ctor::Dep),
        false,
        "Test-only dependencies (never fetched for external packages).",
    ),
    f(
        "grants",
        Ty::List(Ctor::Grant),
        false,
        "Root-only approvals for transitive dependencies' authority.",
    ),
    f(
        "toolchain",
        Ty::Str,
        false,
        "Blood compiler version pin (`X.Y.Z`); standalone `package.blood` only.",
    ),
];

const WORKSPACE_FIELDS: &[Field] = &[
    f(
        "members",
        Ty::Strs,
        true,
        "Workspace member paths, e.g. `\"app\"` or `\"pkg/*\"`.",
    ),
    f(
        "default",
        Ty::Strs,
        false,
        "Default member subset for bare workspace commands.",
    ),
    f(
        "grants",
        Ty::List(Ctor::Grant),
        false,
        "Root-only approvals for transitive dependencies' authority.",
    ),
    f(
        "toolchain",
        Ty::Str,
        false,
        "Blood compiler version pin (`X.Y.Z`).",
    ),
];

const DEP_FIELDS: &[Field] = &[
    f("name", Ty::Str, true, "Dependency package name."),
    f(
        "source",
        Ty::DepSource,
        false,
        "Where the dependency comes from (default `.Workspace`).",
    ),
    f(
        "caps",
        Ty::Caps,
        false,
        "Capabilities granted to this dependency.",
    ),
    f(
        "allow_ffi",
        Ty::Bool,
        false,
        "Allow this dependency to define or link native FFI symbols.",
    ),
    f(
        "allow_callbacks",
        Ty::Strs,
        false,
        "Exact `@export`/`@c_fn` C names an external dependency may define (needs `allow_ffi: true`).",
    ),
];

const GRANT_FIELDS: &[Field] = &[
    f(
        "via",
        Ty::Strs,
        true,
        "Dependency chain from a root `Dep` to the approved package (at least two names).",
    ),
    f(
        "source",
        Ty::GrantSource,
        true,
        "The target's origin (`.Blood` or `.Git { url, path? }`).",
    ),
    f(
        "caps",
        Ty::Caps,
        false,
        "Maximum capabilities the granted package may hold.",
    ),
    f(
        "allow_ffi",
        Ty::Bool,
        false,
        "Allow the granted package to use native FFI.",
    ),
    f(
        "allow_callbacks",
        Ty::Strs,
        false,
        "Exact C callback names the granted package may define (needs `allow_ffi: true`).",
    ),
];

const FFI_FIELDS: &[Field] = &[
    f(
        "symbols",
        Ty::Strs,
        false,
        "C symbol names `extern service` and `@export` may reference (exact or trailing `*` glob).",
    ),
    f(
        "archives",
        Ty::List(Ctor::Archive),
        false,
        "Pinned, SHA-256-verified prebuilt native archives.",
    ),
    f(
        "links",
        Ty::List(Ctor::Link),
        false,
        "Native link entries, each with an optional `target`.",
    ),
    f(
        "common",
        Ty::Ctor(Ctor::LinkSection),
        false,
        "Link inputs for all targets (mutually exclusive with `links`).",
    ),
    f(
        "macos",
        Ty::Ctor(Ctor::LinkSection),
        false,
        "Link inputs for Apple targets (mutually exclusive with `links`).",
    ),
    f(
        "linux",
        Ty::Ctor(Ctor::LinkSection),
        false,
        "Link inputs for Linux targets (mutually exclusive with `links`).",
    ),
    f(
        "windows",
        Ty::Ctor(Ctor::LinkSection),
        false,
        "Link inputs for Windows targets (mutually exclusive with `links`).",
    ),
];

const WINDOWS_FIELDS: &[Field] = &[
    f(
        "icon",
        Ty::Str,
        false,
        "Package-relative `.ico` file embedded as the PE icon.",
    ),
    f("product", Ty::Str, false, "PE `ProductName` string."),
    f(
        "description",
        Ty::Str,
        false,
        "PE `FileDescription` string.",
    ),
    f("company", Ty::Str, false, "PE `CompanyName` string."),
    f("copyright", Ty::Str, false, "PE `LegalCopyright` string."),
];

const BATCH_FIELDS: &[Field] = &[
    f("name", Ty::Str, true, "Batch name shown in the file column."),
    f(
        "marks",
        Ty::Marks,
        false,
        "Batch marks (`.Early`, `.Group`, `.Leaf`, `.Test`).",
    ),
    f(
        "include",
        Ty::Strs,
        false,
        "Git-style pathspecs claimed by this batch (`*` crosses `/`).",
    ),
    f(
        "exclude",
        Ty::Strs,
        false,
        "Pathspecs removed from this batch only.",
    ),
];

const ARCHIVE_FIELDS: &[Field] = &[
    f(
        "target",
        Ty::Str,
        true,
        "Canonical Blood short target name, e.g. `\"linux-x64\"`.",
    ),
    f(
        "url",
        Ty::Str,
        true,
        "`https://` URL ending in `.tar.gz` or `.zip`.",
    ),
    f("sha256", Ty::Str, true, "64 lowercase hexadecimal digits."),
];

const LINK_ENTRY_FIELDS: &[Field] = &[
    f(
        "target",
        Ty::Str,
        false,
        "Target selector: `\"apple\"`, an OS word, or an exact target name.",
    ),
    f(
        "c_sources",
        Ty::Strs,
        false,
        "C/Objective-C sources compiled before linking, relative to the package.",
    ),
    f(
        "include_dirs",
        Ty::Strs,
        false,
        "C include directories relative to the package.",
    ),
    f("c_flags", Ty::Strs, false, "Extra C compiler flags."),
    f("libs", Ty::Strs, false, "Native libraries to link."),
    f(
        "lib_dirs",
        Ty::Strs,
        false,
        "Native library search directories.",
    ),
    f("frameworks", Ty::Strs, false, "Apple frameworks to link."),
    f("ld_flags", Ty::Strs, false, "Extra linker flags."),
];

const LINK_SECTION_FIELDS: &[Field] = &[
    f(
        "c_sources",
        Ty::Strs,
        false,
        "C/Objective-C sources compiled before linking, relative to the package.",
    ),
    f(
        "include_dirs",
        Ty::Strs,
        false,
        "C include directories relative to the package.",
    ),
    f("c_flags", Ty::Strs, false, "Extra C compiler flags."),
    f("libs", Ty::Strs, false, "Native libraries to link."),
    f(
        "lib_dirs",
        Ty::Strs,
        false,
        "Native library search directories.",
    ),
    f("frameworks", Ty::Strs, false, "Apple frameworks to link."),
    f("ld_flags", Ty::Strs, false, "Extra linker flags."),
];

const DEP_PATH_FIELDS: &[Field] = &[f(
    "path",
    Ty::Str,
    true,
    "Local dependency directory, relative to this package.",
)];

const DEP_GIT_FIELDS: &[Field] = &[
    f("url", Ty::Str, true, "Git repository URL (or `github:owner/repo`)."),
    f(
        "rev",
        Ty::Str,
        false,
        "Exact revision; at most one of `rev`, `tag`, `branch`.",
    ),
    f(
        "tag",
        Ty::Str,
        false,
        "Git tag; at most one of `rev`, `tag`, `branch`.",
    ),
    f(
        "branch",
        Ty::Str,
        false,
        "Git branch; at most one of `rev`, `tag`, `branch`.",
    ),
    f("version", Ty::Str, false, "Expected package version."),
    f(
        "hash",
        Ty::Str,
        false,
        "Pin content hash: `blake3:` and 64 lowercase hex digits.",
    ),
    f(
        "path",
        Ty::Str,
        false,
        "Subdirectory inside the repository that holds the package.",
    ),
];

const GRANT_GIT_FIELDS: &[Field] = &[
    f("url", Ty::Str, true, "Git repository URL."),
    f(
        "path",
        Ty::Str,
        false,
        "Subdirectory inside the repository that holds the package.",
    ),
];

fn fields(ctor: Ctor) -> &'static [Field] {
    match ctor {
        Ctor::Package => PACKAGE_FIELDS,
        Ctor::Workspace => WORKSPACE_FIELDS,
        Ctor::Dep => DEP_FIELDS,
        Ctor::Grant => GRANT_FIELDS,
        Ctor::Ffi => FFI_FIELDS,
        Ctor::Windows => WINDOWS_FIELDS,
        Ctor::Batch => BATCH_FIELDS,
        Ctor::Archive => ARCHIVE_FIELDS,
        Ctor::Link => LINK_ENTRY_FIELDS,
        Ctor::LinkSection => LINK_SECTION_FIELDS,
        Ctor::DepPath => DEP_PATH_FIELDS,
        Ctor::DepGit => DEP_GIT_FIELDS,
        Ctor::GrantGit => GRANT_GIT_FIELDS,
        Ctor::Unknown => &[],
    }
}

fn field_spec(ctor: Ctor, name: &str) -> Option<&'static Field> {
    fields(ctor).iter().find(|field| field.name == name)
}

fn ty_label(ty: Ty) -> String {
    match ty {
        Ty::Str => "str".into(),
        Ty::Bool => "bool".into(),
        Ty::Trust => ".User | .Compiler | .Std".into(),
        Ty::Caps => "[Cap]".into(),
        Ty::Marks => "[Mark]".into(),
        Ty::Strs => "[str]".into(),
        Ty::DepSource => ".Workspace | .Blood | .Path { .. } | .Git { .. }".into(),
        Ty::GrantSource => ".Blood | .Git { .. }".into(),
        Ty::Ctor(ctor) => ctor.display().into(),
        Ty::List(ctor) => format!("[{}]", ctor.display()),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TokKind {
    Ident,
    Str,
    Num,
    Dot,
    Punct(char),
    Other,
}

struct Tok<'a> {
    kind: TokKind,
    text: &'a str,
    end: usize,
}

/// Tokenize `src`, skipping whitespace and `//` comments. Returns the tokens
/// and whether the text ends inside an unterminated string literal.
fn tokenize(src: &str) -> (Vec<Tok<'_>>, bool) {
    let mut toks = Vec::new();
    let bytes = src.as_bytes();
    let mut i = 0;
    while i < src.len() {
        let c = src[i..].chars().next().unwrap();
        if c.is_whitespace() {
            i += c.len_utf8();
            continue;
        }
        if c == '/' && bytes.get(i + 1) == Some(&b'/') {
            while i < src.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        let start = i;
        if c == '"' {
            i += 1;
            let mut closed = false;
            while i < src.len() {
                let ch = src[i..].chars().next().unwrap();
                if ch == '\\' {
                    i += 1;
                    if i < src.len() {
                        i += src[i..].chars().next().unwrap().len_utf8();
                    }
                } else if ch == '"' {
                    i += 1;
                    closed = true;
                    break;
                } else {
                    i += ch.len_utf8();
                }
            }
            if !closed {
                return (toks, true);
            }
            toks.push(Tok {
                kind: TokKind::Str,
                text: &src[start..i],
                end: i,
            });
            continue;
        }
        if c.is_ascii_alphabetic() || c == '_' {
            i += 1;
            while i < src.len() {
                let b = bytes[i];
                if b.is_ascii_alphanumeric() || b == b'_' {
                    i += 1;
                } else {
                    break;
                }
            }
            toks.push(Tok {
                kind: TokKind::Ident,
                text: &src[start..i],
                end: i,
            });
            continue;
        }
        if c.is_ascii_digit() {
            i += 1;
            while i < src.len() {
                let b = bytes[i];
                if b.is_ascii_alphanumeric() || b == b'_' {
                    i += 1;
                } else {
                    break;
                }
            }
            toks.push(Tok {
                kind: TokKind::Num,
                text: &src[start..i],
                end: i,
            });
            continue;
        }
        if c == '.' {
            i += 1;
            toks.push(Tok {
                kind: TokKind::Dot,
                text: &src[start..i],
                end: i,
            });
            continue;
        }
        if "{}[]():,".contains(c) {
            i += c.len_utf8();
            toks.push(Tok {
                kind: TokKind::Punct(c),
                text: &src[start..i],
                end: i,
            });
            continue;
        }
        i += c.len_utf8();
        toks.push(Tok {
            kind: TokKind::Other,
            text: &src[start..i],
            end: i,
        });
    }
    (toks, false)
}

fn is_punct(tok: Option<&Tok>, c: char) -> bool {
    tok.is_some_and(|tok| tok.kind == TokKind::Punct(c))
}

/// First top-level word outside comments, used to recognize a manifest by content.
fn leading_tag(src: &str) -> Option<&str> {
    let bytes = src.as_bytes();
    let mut i = 0;
    while i < src.len() {
        let c = src[i..].chars().next()?;
        if c.is_whitespace() {
            i += c.len_utf8();
        } else if c == '/' && bytes.get(i + 1) == Some(&b'/') {
            while i < src.len() && bytes[i] != b'\n' {
                i += 1;
            }
        } else if c.is_ascii_alphabetic() || c == '_' {
            let start = i;
            i += 1;
            while i < src.len()
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_')
            {
                i += 1;
            }
            return Some(&src[start..i]);
        } else {
            return None;
        }
    }
    None
}

/// Whether this buffer should use manifest completion.
pub fn is_manifest(file: Option<&Path>, src: &str) -> bool {
    file.and_then(Path::file_name)
        .and_then(|name| name.to_str())
        .is_some_and(|name| name == "package.blood" || name == "workspace.blood")
        || matches!(leading_tag(src), Some("Package" | "Workspace"))
}

/// Whether the buffer holds a `Workspace { .. }` manifest.
pub fn is_workspace(file: Option<&Path>, src: &str) -> bool {
    file.and_then(Path::file_name)
        .and_then(|name| name.to_str())
        .is_some_and(|name| name == "workspace.blood")
        || leading_tag(src) == Some("Workspace")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Elem {
    Str,
    Cap,
    Mark,
    Ctor(Ctor),
}

enum CtorState {
    ExpectField,
    AfterName(String),
    InValue(Option<&'static Field>),
}

enum ListState {
    ExpectElem,
    InElem,
}

enum Frame {
    Ctor {
        ctor: Ctor,
        seen: Vec<String>,
        state: CtorState,
    },
    List {
        elem: Option<Elem>,
        state: ListState,
    },
}

/// Mark the value (or list element) that just ended as complete in its parent.
fn value_done(stack: &mut [Frame]) {
    let Some(parent) = stack.last_mut() else {
        return;
    };
    match parent {
        Frame::Ctor { state, .. } => {
            if matches!(state, CtorState::InValue(_)) {
                *state = CtorState::ExpectField;
            }
        }
        Frame::List { state, .. } => {
            if matches!(state, ListState::InElem) {
                *state = ListState::ExpectElem;
            }
        }
    }
}

fn elem_for(ty: Ty) -> Option<Elem> {
    match ty {
        Ty::Caps => Some(Elem::Cap),
        Ty::Marks => Some(Elem::Mark),
        Ty::Strs => Some(Elem::Str),
        Ty::List(ctor) => Some(Elem::Ctor(ctor)),
        _ => None,
    }
}

/// The list element type for a `[` opened while the top frame is a constructor
/// value, or `None` when the list is not attached to a known field.
fn list_elem(stack: &[Frame]) -> Option<Elem> {
    match stack.last() {
        Some(Frame::Ctor {
            state: CtorState::InValue(Some(field)),
            ..
        }) => elem_for(field.ty),
        _ => None,
    }
}

fn brace_ctor(before_brace: &[Tok], stack: &[Frame]) -> Ctor {
    let Some(prev) = before_brace.last() else {
        return Ctor::Unknown;
    };
    if prev.kind != TokKind::Ident {
        return Ctor::Unknown;
    }
    let after_dot = before_brace.len() >= 2 && before_brace[before_brace.len() - 2].kind == TokKind::Dot;
    if after_dot {
        return match prev.text {
            "Path" => Ctor::DepPath,
            "Git" => match stack.last() {
                Some(Frame::Ctor {
                    ctor: Ctor::Grant,
                    state: CtorState::InValue(Some(field)),
                    ..
                }) if field.name == "source" => Ctor::GrantGit,
                _ => Ctor::DepGit,
            },
            _ => Ctor::Unknown,
        };
    }
    match prev.text {
        "Package" => Ctor::Package,
        "Workspace" => Ctor::Workspace,
        "Dep" => Ctor::Dep,
        "Grant" => Ctor::Grant,
        "Ffi" => Ctor::Ffi,
        "Windows" => Ctor::Windows,
        "Batch" => Ctor::Batch,
        "Archive" => Ctor::Archive,
        "Link" => {
            if matches!(
                stack.last(),
                Some(Frame::List {
                    elem: Some(Elem::Ctor(Ctor::Link)),
                    ..
                })
            ) {
                Ctor::Link
            } else {
                Ctor::LinkSection
            }
        }
        _ => Ctor::Unknown,
    }
}

fn item(label: &str, kind: Kind, detail: &str, doc: &str) -> Value {
    let mut item = json!({"label": label, "kind": kind});
    if !detail.is_empty() {
        item["detail"] = json!(detail);
    }
    if !doc.is_empty() {
        item["documentation"] = json!({"kind": "markdown", "value": doc});
    }
    item
}

fn field_items(ctor: Ctor, seen: &[String], prefix: &str) -> Vec<Value> {
    fields(ctor)
        .iter()
        .filter(|field| !seen.iter().any(|name| name == field.name))
        .filter(|field| field.name.starts_with(prefix))
        .map(|field| {
            let mut doc = field.doc.to_string();
            if field.required {
                doc.push_str("\n\nRequired.");
            } else {
                doc.push_str("\n\nOptional.");
            }
            item(
                field.name,
                Kind::FIELD,
                &format!("{}: {}", field.name, ty_label(field.ty)),
                &doc,
            )
        })
        .collect()
}

fn word_items(words: &[(&'static str, &'static str)], prefix: &str, dot: bool, detail: &str) -> Vec<Value> {
    words
        .iter()
        .filter(|(word, _)| word.starts_with(prefix))
        .map(|(word, doc)| {
            let label = if dot { (*word).to_string() } else { format!(".{word}") };
            item(&label, Kind::ENUM_MEMBER, detail, doc)
        })
        .collect()
}

fn ctor_items(ctors: &[Ctor], prefix: &str) -> Vec<Value> {
    ctors
        .iter()
        .filter(|ctor| ctor.display().starts_with(prefix))
        .map(|ctor| item(ctor.display(), Kind::STRUCT, &format!("{} {{ .. }}", ctor.display()), ctor.doc()))
        .collect()
}

fn value_items(field: &Field, prefix: &str, dot: bool) -> Vec<Value> {
    match field.ty {
        Ty::Trust => word_items(TRUST_WORDS, prefix, dot, "trust"),
        Ty::DepSource => word_items(DEP_SOURCE_WORDS, prefix, dot, "source"),
        Ty::GrantSource => word_items(GRANT_SOURCE_WORDS, prefix, dot, "source"),
        Ty::Ctor(ctor) if !dot => ctor_items(&[ctor], prefix),
        Ty::Bool if !dot => ["true", "false"]
            .iter()
            .filter(|word| word.starts_with(prefix))
            .map(|word| item(word, Kind::KEYWORD, "bool", ""))
            .collect(),
        _ => Vec::new(),
    }
}

fn list_items(elem: Option<Elem>, prefix: &str, dot: bool) -> Vec<Value> {
    match elem {
        Some(Elem::Cap) => word_items(CAP_WORDS, prefix, dot, "Cap"),
        Some(Elem::Mark) => word_items(MARK_WORDS, prefix, dot, "ManifestMark"),
        Some(Elem::Ctor(ctor)) if !dot => ctor_items(&[ctor], prefix),
        _ => Vec::new(),
    }
}

fn root_items(prefix: &str, workspace: bool) -> Vec<Value> {
    let ctors: &[Ctor] = if workspace {
        &[Ctor::Workspace]
    } else {
        &[Ctor::Package]
    };
    ctor_items(ctors, prefix)
}

/// Manifest completion at byte offset `at`, or `None` when the text does not
/// look like a manifest at all.
pub fn complete(src: &str, at: usize, workspace: bool) -> Option<Vec<Value>> {
    let at = at.min(src.len());
    let (mut toks, open_string) = tokenize(&src[..at]);
    if open_string {
        return Some(Vec::new());
    }
    let mut prefix = "";
    if let Some(last) = toks.last() {
        if last.kind == TokKind::Ident && last.end == at {
            prefix = last.text;
            toks.pop();
        }
    }
    let after_dot = toks.last().is_some_and(|tok| tok.kind == TokKind::Dot);
    let before_prefix = &toks[..];

    let mut stack: Vec<Frame> = Vec::new();
    for (index, tok) in before_prefix.iter().enumerate() {
        let next = before_prefix.get(index + 1);
        match tok.kind {
            TokKind::Punct('{') => {
                let ctor = brace_ctor(&before_prefix[..index], &stack);
                stack.push(Frame::Ctor {
                    ctor,
                    seen: Vec::new(),
                    state: CtorState::ExpectField,
                });
            }
            TokKind::Punct('}') => {
                if matches!(stack.last(), Some(Frame::Ctor { .. })) {
                    stack.pop();
                    value_done(&mut stack);
                }
            }
            TokKind::Punct('[') => {
                let elem = list_elem(&stack);
                stack.push(Frame::List {
                    elem,
                    state: ListState::ExpectElem,
                });
            }
            TokKind::Punct(']') => {
                if matches!(stack.last(), Some(Frame::List { .. })) {
                    stack.pop();
                    value_done(&mut stack);
                }
            }
            TokKind::Punct(',') => match stack.last_mut() {
                Some(Frame::Ctor { state, .. }) => *state = CtorState::ExpectField,
                Some(Frame::List { state, .. }) => *state = ListState::ExpectElem,
                None => {}
            },
            TokKind::Punct(':') => {
                if let Some(Frame::Ctor { ctor, seen, state }) = stack.last_mut() {
                    if let CtorState::AfterName(name) = state {
                        seen.push(name.clone());
                        let field = field_spec(*ctor, name);
                        *state = CtorState::InValue(field);
                    }
                }
            }
            TokKind::Ident => {
                let next_is_brace = is_punct(next, '{');
                match stack.last_mut() {
                    Some(Frame::Ctor { state, .. }) => match state {
                        CtorState::ExpectField | CtorState::AfterName(_) => {
                            *state = CtorState::AfterName(tok.text.to_string());
                        }
                        CtorState::InValue(_) => {
                            if !next_is_brace {
                                *state = CtorState::ExpectField;
                            }
                        }
                    },
                    Some(Frame::List { state, .. }) => {
                        *state = if next_is_brace {
                            ListState::InElem
                        } else {
                            ListState::ExpectElem
                        };
                    }
                    None => {}
                }
            }
            TokKind::Str | TokKind::Num | TokKind::Other => {
                if let Some(Frame::Ctor { state, .. }) = stack.last_mut() {
                    if matches!(state, CtorState::InValue(_)) {
                        *state = CtorState::ExpectField;
                    }
                } else if let Some(Frame::List { state, .. }) = stack.last_mut() {
                    *state = ListState::ExpectElem;
                }
            }
            TokKind::Punct(_) | TokKind::Dot => {}
        }
    }

    let items = match stack.last() {
        None => {
            if before_prefix.is_empty() {
                root_items(prefix, workspace)
            } else {
                Vec::new()
            }
        }
        Some(Frame::Ctor { ctor, seen, state }) => match state {
            CtorState::ExpectField => field_items(*ctor, seen, prefix),
            CtorState::AfterName(_) => Vec::new(),
            CtorState::InValue(Some(field)) => value_items(field, prefix, after_dot),
            CtorState::InValue(None) => Vec::new(),
        },
        Some(Frame::List { elem, state }) => match state {
            ListState::ExpectElem => list_items(*elem, prefix, after_dot),
            ListState::InElem => Vec::new(),
        },
    };
    Some(items)
}

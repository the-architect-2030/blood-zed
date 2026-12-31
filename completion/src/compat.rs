//! Keep completion metadata aligned with the compiler installed by the user.
//! The bundled snapshot is the offline baseline; a newer compiler is queried
//! once per version and cached outside the project.
use crate::index::{self, Symbol, Symbols};
use serde_json::Value;
use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    process::Command,
};

pub const BUNDLED_BLOOD: &str = "0.0.28";

fn kind_for(kind: &str) -> Option<(lsp_types::CompletionItemKind, bool)> {
    use lsp_types::CompletionItemKind as K;
    Some(match kind {
        "fn" => (K::FUNCTION, false),
        "struct" => (K::STRUCT, false),
        "enum" => (K::ENUM, false),
        "trait" => (K::INTERFACE, false),
        "service" => (K::INTERFACE, true),
        "layer" | "bundle" => (K::MODULE, true),
        "const" => (K::CONSTANT, false),
        "refined" | "type" => (K::TYPE_PARAMETER, false),
        _ => return None,
    })
}

fn top_level_parts(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut start = 0;
    for (i, c) in text.char_indices() {
        match c {
            '<' | '(' | '[' | '{' => depth += 1,
            '>' | ')' | ']' | '}' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(text[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    let tail = text[start..].trim();
    if !tail.is_empty() {
        parts.push(tail);
    }
    parts
}

fn parameter_list(sig: &str) -> Option<&str> {
    let start = sig.find('(')? + 1;
    let mut depth = 1i32;
    for (offset, c) in sig[start..].char_indices() {
        match c {
            '(' | '<' | '[' | '{' => depth += 1,
            ')' | '>' | ']' | '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&sig[start..start + offset]);
                }
            }
            _ => {}
        }
    }
    None
}

fn param_type(param: &str) -> String {
    let Some((_, ty)) = param.split_once(':') else {
        return String::new();
    };
    let ty = ty.trim();
    let ty = ty.split('<').next().unwrap_or(ty).trim();
    ty.trim_start_matches(['&', ' '])
        .trim_start_matches("mut ")
        .trim()
        .to_owned()
}

fn return_type(sig: &str) -> String {
    let Some((_, rest)) = sig.split_once("->") else {
        return String::new();
    };
    let end = [
        " needs ",
        " fails ",
        " where ",
        " from ",
        " requires ",
        " ensures ",
    ]
    .iter()
    .filter_map(|marker| rest.find(marker))
    .min()
    .or_else(|| rest.find('{'))
    .unwrap_or(rest.len());
    rest[..end].trim().to_owned()
}

/// Converts one `blood map --sig --docs --json` row into the completion schema.
/// Rows whose structure changed in a future compiler are skipped rather than
/// guessed. Existing bundled symbols supply prelude flags and fallback docs.
pub fn from_map(rows: &[Value], bundled: &Symbols) -> Symbols {
    let mut out = Symbols::new();
    for row in rows {
        let Some(name) = row.get("name").and_then(Value::as_str) else {
            continue;
        };
        if !name.starts_with("std.") || name.starts_with("std.rt.") {
            continue;
        }
        if row
            .get("visibility")
            .and_then(Value::as_str)
            .is_some_and(|v| v != "pub")
        {
            continue;
        }
        let Some(kind_text) = row.get("kind").and_then(Value::as_str) else {
            continue;
        };
        let Some((kind, is_service)) = kind_for(kind_text) else {
            continue;
        };
        let signature = row
            .get("sig")
            .and_then(Value::as_str)
            .unwrap_or(name)
            .to_owned();
        if signature.is_empty() {
            continue;
        }
        let old = bundled.get(name);
        let module = row
            .get("module")
            .and_then(Value::as_str)
            .unwrap_or("std")
            .replace('/', ".");
        let params: Vec<String> = if kind == lsp_types::CompletionItemKind::FUNCTION {
            parameter_list(&signature)
                .map(|p| {
                    top_level_parts(p)
                        .into_iter()
                        .map(|part| part.split_whitespace().collect::<Vec<_>>().join(" "))
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let receiver = params.first().map(|p| param_type(p)).unwrap_or_default();
        let ty = if kind == lsp_types::CompletionItemKind::FUNCTION {
            return_type(&signature)
        } else if kind == lsp_types::CompletionItemKind::CONSTANT {
            signature
                .split_once(':')
                .map(|(_, t)| t.split('=').next().unwrap_or(t).trim().to_owned())
                .unwrap_or_default()
        } else {
            String::new()
        };
        let docs = row
            .get("doc")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| old.map(|s| s.docs.clone()))
            .unwrap_or_default();
        out.insert(
            name.to_owned(),
            Symbol {
                kind,
                signature,
                docs,
                ty,
                receiver,
                params,
                prelude: old.is_some_and(|s| s.prelude),
                service: is_service || old.is_some_and(|s| s.service),
                private: false,
                namespace: module,
            },
        );
    }
    out
}

pub fn parse_map(text: &str, bundled: &Symbols) -> Option<Symbols> {
    let value: Value = serde_json::from_str(text).ok()?;
    let rows = value.get("sigs")?.as_array()?;
    let symbols = from_map(rows, bundled);
    (symbols.len() >= 100
        && ["std.text.len", "std.Vec", "std.sys.Stdio"]
            .iter()
            .all(|name| symbols.contains_key(*name)))
    .then_some(symbols)
}

/// Service and trait operations are members of their owner in `blood map`, not
/// standalone rows. `blood show --sig <owner>` lists them; add them back so
/// service calls like `std.sys.Stdio.write_out` stay discoverable.
pub fn parse_member_ops(
    owner: &str,
    module: &str,
    output: &str,
    bundled: &Symbols,
) -> Vec<(String, Symbol)> {
    let mut out = Vec::new();
    for line in output.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with("fn ") || trimmed.starts_with("priv fn ") {
            continue;
        }
        let Some(paren) = trimmed.find('(') else {
            continue;
        };
        let head = trimmed[3..paren].trim();
        let op_name = head.split('<').next().unwrap_or(head).trim();
        if op_name.is_empty() || op_name.contains(char::is_whitespace) {
            continue;
        }
        let key = format!("{owner}.{op_name}");
        let signature = format!("pub fn {owner}.{}", &trimmed[3..]);
        let params: Vec<String> = parameter_list(&signature)
            .map(|p| {
                top_level_parts(p)
                    .into_iter()
                    .map(|part| part.split_whitespace().collect::<Vec<_>>().join(" "))
                    .collect()
            })
            .unwrap_or_default();
        let old = bundled.get(&key);
        let receiver = params.first().map(|p| param_type(p)).unwrap_or_default();
        out.push((
            key,
            Symbol {
                kind: lsp_types::CompletionItemKind::FUNCTION,
                docs: old.map(|s| s.docs.clone()).unwrap_or_default(),
                ty: return_type(&signature),
                receiver,
                params,
                prelude: old.is_some_and(|s| s.prelude),
                service: false,
                private: false,
                namespace: module.to_owned(),
                signature,
            },
        ));
    }
    out
}

fn add_member_ops(symbols: &mut Symbols, rows: &[Value], bundled: &Symbols, cwd: &Path) -> usize {
    let owners: Vec<(String, String)> = rows
        .iter()
        .filter_map(|row| {
            let kind = row.get("kind")?.as_str()?;
            if !matches!(kind, "service" | "trait" | "bundle") {
                return None;
            }
            if row
                .get("visibility")
                .and_then(Value::as_str)
                .is_some_and(|v| v != "pub")
            {
                return None;
            }
            let name = row.get("name")?.as_str()?;
            if !name.starts_with("std.") || name.starts_with("std.rt.") {
                return None;
            }
            let module = row
                .get("module")
                .and_then(Value::as_str)
                .unwrap_or("std")
                .replace('/', ".");
            Some((name.to_owned(), module))
        })
        .collect();
    use rayon::prelude::*;
    let pool = rayon::ThreadPoolBuilder::new().num_threads(4).build().ok();
    let fetch = |(owner, module): &(String, String)| -> (String, String, Option<String>) {
        let output = Command::new("blood")
            .args(["show", "--sig", owner])
            .current_dir(cwd)
            .output()
            .ok();
        let text = output
            .filter(|o| o.status.success())
            .and_then(|o| String::from_utf8(o.stdout).ok());
        (owner.clone(), module.clone(), text)
    };
    let results: Vec<_> = match &pool {
        Some(pool) => pool.install(|| owners.par_iter().map(fetch).collect()),
        None => owners.iter().map(fetch).collect(),
    };
    let mut added = 0usize;
    for (owner, module, text) in results {
        if let Some(text) = text {
            let ops = parse_member_ops(&owner, &module, &text, bundled);
            added += ops.len();
            for (key, symbol) in ops {
                symbols.insert(key, symbol);
            }
        } else {
            // Older compilers may not support `show --sig` for a service; keep
            // the bundled operations for this owner rather than losing them.
            let prefix = format!("{owner}.");
            for (key, symbol) in bundled {
                if key
                    .strip_prefix(&prefix)
                    .is_some_and(|rest| !rest.contains('.'))
                {
                    symbols.insert(key.clone(), symbol.clone());
                    added += 1;
                }
            }
        }
    }
    added
}

fn compiler_version() -> Option<String> {
    let output = Command::new("blood").arg("--version").output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let version = text.split_whitespace().nth(1)?.to_owned();
    version.chars().next()?.is_ascii_digit().then_some(version)
}

fn cache_file(version: &str) -> Option<PathBuf> {
    let key: String = version
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "._-".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    let base = env::var_os("BLOOD_ZED_CACHE")
        .map(PathBuf::from)
        .or_else(|| {
            env::var_os("XDG_CACHE_HOME")
                .map(PathBuf::from)
                .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
                .map(|p| p.join("blood-zed"))
        })?;
    Some(base.join(format!("std-{key}.jsonl")))
}

fn refresh(version: &str, bundled: &Symbols, cwd: &Path) -> Option<Symbols> {
    let output = Command::new("blood")
        .args(["map", "--sig", "--docs", "--json", "std.*"])
        .current_dir(cwd)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    let rows = value.get("sigs")?.as_array()?;
    let mut symbols = parse_map(&text, bundled)?;
    let added = add_member_ops(&mut symbols, rows, bundled, cwd);
    if env::var_os("BLOOD_ZED_DEBUG").is_some() {
        eprintln!("compat: member operations: {added}");
    }
    if let Some(path) = cache_file(version) {
        if let Some(dir) = path.parent() {
            if fs::create_dir_all(dir).is_ok() {
                let tmp = path.with_extension("jsonl.tmp");
                if let Ok(mut file) = fs::File::create(&tmp) {
                    if index::write_index(&mut file, &symbols).is_ok() {
                        let _ = file.flush();
                        drop(file);
                        let _ = fs::rename(&tmp, &path);
                    }
                }
            }
        }
    }
    Some(symbols)
}

/// Loads bundled symbols, upgrading them when the installed compiler reports a
/// different version. A failed refresh leaves completion working offline.
pub fn load(cwd: &Path) -> Symbols {
    let bundled = index::standard_library();
    if env::var_os("BLOOD_ZED_NO_DYNAMIC_STD").is_some() {
        return bundled;
    }
    let Some(version) = compiler_version() else {
        return bundled;
    };
    if env::var_os("BLOOD_ZED_DEBUG").is_some() {
        eprintln!("compat: compiler version {version}");
    }
    if version == BUNDLED_BLOOD {
        return bundled;
    }
    if let Some(path) = cache_file(&version) {
        if let Ok(text) = fs::read_to_string(&path) {
            if let Ok(symbols) = index::read_index(&text) {
                if !symbols.is_empty() {
                    return symbols;
                }
            }
        }
    }
    let refreshed = refresh(&version, &bundled, cwd);
    if env::var_os("BLOOD_ZED_DEBUG").is_some() {
        eprintln!(
            "compat: refreshed symbols: {:?}",
            refreshed.as_ref().map(|s| s.len())
        );
    }
    refreshed.unwrap_or(bundled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn map_rows_override_signatures_and_keep_docs() {
        let bundled = index::standard_library();
        let rows = vec![
            json!({"name":"std.text.fresh","kind":"fn","visibility":"pub","module":"std",
                "sig":"pub fn std.text.fresh(s: str, n: u64) -> u64","doc":"A fresh API."}),
            json!({"name":"std.text.len","kind":"fn","visibility":"pub","module":"std",
                "sig":"pub fn std.text.len(value: str) -> u64"}),
            json!({"name":"std.sys.Stdio.write_out","kind":"fn","visibility":"pub","module":"std/sys",
                "sig":"pub fn std.sys.Stdio.write_out(bytes: [u8]) fails { IoError }"}),
            json!({"name":"std.Vec","kind":"struct","visibility":"pub","module":"std","sig":"pub struct std.Vec<T>"}),
        ];
        let map = from_map(&rows, &bundled);
        let fresh = &map["std.text.fresh"];
        assert_eq!(fresh.kind, lsp_types::CompletionItemKind::FUNCTION);
        assert_eq!(fresh.params, ["s: str", "n: u64"]);
        assert_eq!(fresh.ty, "u64");
        assert_eq!(fresh.docs, "A fresh API.");
        assert_eq!(map["std.text.len"].params, ["value: str"]);
        assert!(map["std.text.len"].docs.contains("length"));
        assert!(!map["std.text.fresh"].private);
        assert_eq!(map["std.sys.Stdio.write_out"].namespace, "std.sys");
    }

    #[test]
    fn show_member_ops_restore_service_operations() {
        let bundled = index::standard_library();
        let show = "pub shareable service std.sys.Stdio default std.sys.SystemStdio\n  fn write_out(bytes: [u8]) fails { IoError }\n  fn fresh_out(x: u64) -> u64\n  priv fn hidden()\n";
        let ops = parse_member_ops("std.sys.Stdio", "std.sys", show, &bundled);
        let map: Symbols = ops.into_iter().collect();
        assert!(map.contains_key("std.sys.Stdio.write_out"));
        assert!(map.contains_key("std.sys.Stdio.fresh_out"));
        assert!(!map.contains_key("std.sys.Stdio.hidden"));
        assert_eq!(map["std.sys.Stdio.write_out"].params, ["bytes: [u8]"]);
        assert!(map["std.sys.Stdio.write_out"]
            .docs
            .contains("standard output"));
        assert_eq!(
            map["std.sys.Stdio.write_out"].signature,
            "pub fn std.sys.Stdio.write_out(bytes: [u8]) fails { IoError }"
        );
        assert_eq!(map["std.sys.Stdio.fresh_out"].ty, "u64");
        assert_eq!(map["std.sys.Stdio.fresh_out"].namespace, "std.sys");
    }
}

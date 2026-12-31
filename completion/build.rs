use std::{env, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-env-changed=BLOOD_SOURCE");
    let root = env::var_os("BLOOD_SOURCE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("../../blood"))
        .canonicalize()
        .expect("Set BLOOD_SOURCE to a Blood checkout");
    println!("cargo:rustc-env=BLOOD_SOURCE={}", root.display());
    let grammar = root.join("editors/zed/grammars/blood/src");
    println!("cargo:rerun-if-changed={}", grammar.display());
    cc::Build::new()
        .include(&grammar)
        .file(grammar.join("parser.c"))
        .file(grammar.join("scanner.c"))
        .warnings(false)
        .compile("tree-sitter-blood");
}

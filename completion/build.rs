use std::path::Path;

fn main() {
    // Share Zed's pinned parser checkout, prepared by install.sh.
    let grammar = Path::new("../grammars/blood/src");
    assert!(
        grammar.join("parser.c").is_file() && grammar.join("scanner.c").is_file(),
        "Missing Blood grammar. Run ./install.sh from the blood-zed directory first."
    );
    println!("cargo:rerun-if-changed={}", grammar.display());
    cc::Build::new()
        .include(grammar)
        .file(grammar.join("parser.c"))
        .file(grammar.join("scanner.c"))
        .warnings(false)
        .compile("tree-sitter-blood");
}

# Blood Tools for Zed

Blood Tools brings a complete editing experience for
[Blood](https://github.com/anomalyco/blood) to [Zed](https://zed.dev/).
Install one extension from this repository; you do not need the Blood source
tree or a separate syntax extension.

It includes syntax highlighting and indentation, compiler diagnostics,
completion, hover and navigation, project-wide references and rename, inlay
hints, quick fixes, semantic tokens, formatting, test discovery, and an LLDB
debug adapter.

**Status:** Experimental. Tested with Zed 1.34.0 and Blood 0.0.28–0.0.30 on Linux.
Blood is pre-alpha, so newer compilers may change language syntax. The
completion server refreshes standard-library metadata from the installed
compiler and keeps a bundled offline fallback (see
[Future Blood versions](#future-blood-versions)).

## Features

| Phase | Feature | What you get |
| --- | --- | --- |
| 1 | Language support | Blood syntax highlighting, brackets, indentation, comment toggling, outline. |
| 1 | Diagnostics and navigation | Compiler errors while editing, hover docs, go to definition, document/workspace symbols, folding. |
| 1 | Completion | Standard library and project namespaces, locals, parameters, fields and methods, with signatures and docs; function/method completions insert `()` with the cursor inside. |
| 1 | Manifest completion | `package.blood` and `workspace.blood` fields, nested constructors (`Dep`, `Grant`, `Ffi`, `Batch`, `Link`, …) and enum words (`caps`, `marks`, `trust`, `source`), excluding fields already written. |
| 1 | Snippets | `ns`, `main`, `out`, `fn`, `test`, `struct`, `enum`, `for`, `match`. |
| 1 | Tasks | Build, run, test, build with debug symbols, list tests. |
| 2 | Context-aware completion | Missing struct fields, services in `needs`, scope visibility, method return types. |
| 2 | Signature help | Active parameter and documentation inside calls. |
| 3 | Find references | Workspace references for project items, fields, methods and locals. |
| 3 | Rename | Prepare-rename and workspace edits; standard-library symbols are protected. |
| 3 | Inlay hints | Inferred types for unannotated `let` bindings and parameter-name hints for resolved calls. |
| 3 | Code actions | Quick-fix to add a missing `needs { ... }` clause from compiler diagnostics. |
| 3 | Semantic highlighting | LSP semantic tokens for namespaces, types, fields, variables, functions and methods. |
| 4 | Formatter | Official-style four-space layout, inline braces, wrapped signatures, token spacing and blank-line grouping; preserves literals and comments. |
| 4 | Debugger | `blood-lldb` DAP adapter using `lldb-dap`; source breakpoints, stepping, stack frames and locals. |
| 4 | Test discovery | Code lenses on `test`/`prop` items run that test and report the result. |
| 4 | Performance | Incremental open-buffer updates, one project scan, a reusable line index, cached standard library. |
| 4 | Packaging | `scripts/package.sh`, release workflow, installer, and reproducible source archives. |

### Formatter scope

The formatter follows Blood's canonical source layout:

- Four-space indentation for blocks, parameters and continuation clauses.
- Opening braces stay with their header (`fn ... {`, `struct ... {`,
  `if ... {`); closing braces return to the header indent.
- `needs` / `fails` / `from` / `where` clauses join the function signature when
  the result fits within 100 columns; long signatures wrap clauses onto
  4-space indented continuation lines.
- Inline spacing is normalized around commas, colons, assignments, binary
  operators, generics, closures and unary operators, while strings, comments
  and typed numeric literals are preserved verbatim.
- A blank line follows `namespace`, and top-level items are separated by one
  blank line. Repeated blank lines collapse to one.

It is idempotent and never invents or reorders tokens. For inspection or
scripts, `blood-completion --format-stdin < file.blood` prints the formatted
source. **Braces are not forced onto new lines and code blocks are not
expanded**; existing multiline blocks keep their structure while indentation
and spacing are normalized.

### Rename scope

References and rename resolve project declarations, fields, methods and
lexically scoped locals using the Tree-sitter syntax tree. They avoid comments
and strings, and refuse standard-library targets. Renaming a locally shadowed
variable affects only that binding's scope. Type-driven resolution is
syntax-based, so highly generic or macro-generated code may need review before
applying an edit.

## Installation (Linux)

You need [Zed](https://zed.dev/download), Git, Clang 16+, and
[Rust via rustup](https://rustup.rs/). Install the
[Blood CLI](https://github.com/anomalyco/blood#get-started) for diagnostics,
navigation, and project commands.

### 1. Clone and run the installer

```sh
git clone https://github.com/the-architect-2030/blood-zed.git
cd blood-zed
./install.sh
```

The first install needs internet access. The script fetches the pinned
[Tree-sitter grammar](https://github.com/anomalyco/tree-sitter-blood) into
`grammars/blood/`, adds Rust's `wasm32-wasip2` target if needed, and builds
`~/.local/bin/blood-completion`. It installs [tasks.json](tasks.json) only if
you do not already have a Zed tasks file. Run it as your normal user.

### 2. Load the extension in Zed

1. If you previously installed the separate **Blood** syntax extension,
   uninstall it so only one extension registers `.blood` files.
2. Press **Ctrl+Shift+P** and run **zed: install dev extension**.
3. Select the **`blood-zed` folder** containing `extension.toml` and wait for
   Zed to finish building the extension.

Keep `blood-zed` in place. To update, run `git pull && ./install.sh` here,
then rebuild the dev extension in Zed and restart the language servers.

### 3. Enable optional editor features in Zed

Zed disables some LSP features globally by default. Add these to your Zed
`settings.json`:

```json
{
  "inlay_hints": { "enabled": true },
  "languages": {
    "Blood": {
      "formatter": "language_server",
      "semantic_tokens": "combined",
      "format_on_save": "on",
      "show_completions_on_input": true,
      "show_completion_documentation": true,
      "completions": { "lsp": true, "words": "fallback", "words_min_length": 2 }
    }
  }
}
```

`format_on_save` is optional; run **editor: format buffer** manually if you
prefer. The extension ships semantic token style rules in
`languages/blood/semantic_token_rules.json`.

### 4. Try it

Open a folder containing `package.blood` in Zed. If you need a sample, run
`blood new hello` outside this repository and open `hello/`.

- Type `std.sys.Stdio.` and press **Ctrl+Space** to see `write_out` and docs.
- Hover a name or use **Go to Definition**.
- Right-click a symbol → **Find All References** / **Rename Symbol**.
- Trigger **editor: show code actions** on a missing-service error.
- Run **Blood: Build**, **Blood: Run**, and **Blood: Test** from the task
  picker (**Alt+Shift+T**).

## Debugging Blood

The extension registers the `blood-lldb` adapter and uses `lldb-dap`, which is
installed with LLVM on most Linux systems. Build debug info with either:

```sh
blood build --dev --symbols -o target/debug/blood-app
```

or the task **Blood: Build Debug Symbols**. Then create `.zed/debug.json` in
your project (or open the global debug tasks via **zed: open debug tasks**):

```json
[
  {
    "label": "Blood: debug package",
    "adapter": "blood-lldb",
    "request": "launch",
    "program": "$ZED_WORKTREE_ROOT/target/debug/blood-app",
    "cwd": "$ZED_WORKTREE_ROOT",
    "build": {
      "command": "blood",
      "args": ["build", "--dev", "--symbols", "-o", "$ZED_WORKTREE_ROOT/target/debug/blood-app"],
      "cwd": "$ZED_WORKTREE_ROOT"
    }
  }
]
```

Press **F4** (or **debugger: start**), choose the configuration, set a
breakpoint in a `.blood` file, and start debugging. `lldb-dap` maps frames back
to `.blood` source lines using the symbols emitted by `--symbols`. If Zed cannot
find the adapter, set `dap.blood-lldb.binary` to your `lldb-dap` path in
settings. Debugging is supported on Linux with `lldb-dap`; Windows symbol
output is not yet provided by Blood.

## Test discovery and formatting

`test` and `prop` declarations get **Run test: name** code lenses. The command
runs `blood test -k name` in the project directory and reports pass/fail
through an editor notification. The **Blood: List Tests** task runs
`blood test --list`.

Formatting is available through the language server and respects Zed's
`format_on_save`. Use `"formatter": "language_server"` in Blood's language
settings so Zed always selects this formatter. Run **editor: format buffer**
to format manually.

## Future Blood versions

The extension is designed to keep working when Blood changes:

1. **Compiler version detection.** `blood-completion` runs
   `blood --version` at startup.
2. **Versioned standard-library refresh.** When the installed compiler differs
   from the bundled `0.0.30` snapshot, it runs
   `blood map --sig --docs --json std.*`, restores service/trait member
   operations with `blood show --sig <owner>`, and caches the result in
   `$XDG_CACHE_HOME/blood-zed/std-<version>.jsonl` (usually
   `~/.cache/blood-zed/`). Future compiler changes to standard-library names,
   signatures, and docs appear without rebuilding the binary. `blood map`
   omits service operations in 0.0.29, so the member lookup keeps calls such
   as `std.sys.Stdio.write_out` discoverable.
3. **Offline fallback.** If the compiler is missing, old, crashes, or returns
   an unexpected schema, the bundled index remains active. A cached index for
   a version is reused if a later refresh fails.
4. **Pinned syntax grammar.** Syntax highlighting and parsing use the pinned
   `tree-sitter-blood` revision in `extension.toml`. When upstream syntax
   changes, update that revision (and the generated parser in the mirror),
   run `./install.sh`, rebuild, and run the compatibility checks.
5. **Tests.** `verify-compat.mjs` simulates a compiler that reports a new
   version, adds a new standard-library function, verifies cache reuse when
   the compiler cannot refresh, and verifies the bundled fallback. The GitHub
   workflow also runs weekly so regressions are noticed.

Useful development environment variables:

| Variable | Purpose |
| --- | --- |
| `BLOOD_ZED_NO_DYNAMIC_STD=1` | Force the bundled standard-library index. |
| `BLOOD_ZED_CACHE=DIR` | Override the cache directory. |
| `BLOOD_ZED_DEBUG=1` | Print compiler-version refresh diagnostics to stderr. |
| `BLOOD_COMPLETION=/path/to/bin` | Point test scripts at another server binary. |

## Maintainer tasks

Refresh the bundled standard-library snapshot from a latest Blood checkout:

```sh
completion/target/release/blood-completion --export-std /path/to/blood/std > completion/std.jsonl.new &&
  mv completion/std.jsonl.new completion/std.jsonl
```

Or use the refresh cache generated by the installed compiler:

```sh
rm -f "$HOME/.cache/blood-zed/std-<VERSION>.jsonl"
# run the completion server once through Zed or verify.mjs to populate the cache
cp "$HOME/.cache/blood-zed/std-<VERSION>.jsonl" completion/std.jsonl
```

Then update `BUNDLED_BLOOD` in `completion/src/compat.rs`, run `./install.sh`, and run the verification suite.

Build a distributable archive (source, prebuilt completion binary, and WASM):

```sh
./install.sh
./scripts/package.sh
# -> dist/blood-zed-<version>-linux-x86_64.tar.gz
```

Releasing a tag matching `extension.toml` (`v0.2.1`) runs `.github/workflows/release.yml`, which builds
and attaches the archive to the GitHub release. `checks.yml` runs Rust tests,
WASM compilation, language-server features, compatibility checks, snippets,
tasks, and the debugger breakpoint test on every push and weekly.

## Verification

```sh
cargo test --locked --release --manifest-path completion/Cargo.toml
cargo clippy --locked --release --manifest-path completion/Cargo.toml --all-targets -- -D warnings
cargo build --locked --release --target wasm32-wasip2
node verify.mjs
node verify.mjs native
node verify-regressions.mjs
node verify-compat.mjs
node verify-compat.mjs offline
node verify-tasks.mjs
node verify-debug.mjs
```

The scripts create and clean up disposable Blood packages; they do not modify
your project files. `verify-debug.mjs` skips when `lldb-dap` is unavailable.

## Troubleshooting

| Problem | What to check |
| --- | --- |
| Cargo cannot find `parser.c` or `scanner.c` | Run `./install.sh` from this repository; it fetches the pinned grammar. |
| Zed shows plain text | Check that **Blood Tools** is installed and the language selector says **Blood**; uninstall the old Blood syntax extension. |
| Completions are missing | Check that `~/.local/bin/blood-completion` is executable and first on `PATH`; restart the language servers after rebuilding. |
| Diagnostics or navigation are missing | Make sure `blood` is on the terminal PATH, then run `blood check` in the package directory. |
| No inlay hints or semantic colors | Apply the Zed settings above and restart the Blood language servers. |
| Code lenses do not run tests | Check `blood test` works in the project directory, then click **Run test: name** and inspect the notification. |
| Debugger will not start | Ensure `lldb-dap` is on PATH, `blood build --dev --symbols` produced the binary, and `program` points at that binary. |
| Active Blood release is not `0.0.30` | Completion auto-refreshes into the cache (verified with 0.0.29 and 0.0.30). For grammar syntax changes, update the pinned revision and reinstall. |

## Credits

The [language configuration and queries](languages/blood/) and the public
signatures and documentation in the bundled index come from
[Blood v0.0.30](https://github.com/anomalyco/blood/tree/v0.0.30) (the snapshot
index was generated with the Blood 0.0.30 compiler's `blood map`/`blood show`
output and its public docs).
The parser comes from
[tree-sitter-blood at 5386830](https://github.com/anomalyco/tree-sitter-blood/tree/53868306130cb4039580b2d12bf9d57684f93ab8),
the revision pinned by Blood 0.0.30's own Zed extension, with one local patch
on the [Blood Tools fork](https://github.com/the-architect-2030/tree-sitter-blood/tree/69b631545a98e4f5fc3227798dae36d7217f855d)
exposing `${` as a named `interpolation_start` node so `${...}` bracket pairs
highlight and match like braces.
These upstream materials are copyright 2026 Anomaly and distributed under
the [MIT license](LICENSE-BLOOD).

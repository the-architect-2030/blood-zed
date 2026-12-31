# Blood Tools for Zed

Blood Tools brings **syntax highlighting, autocomplete, signature help, and
compiler diagnostics** to [Blood](https://github.com/anomalyco/blood) in
[Zed](https://zed.dev/). Install one extension from this repository. You
don't need the Blood source tree or a separate syntax extension.

Type `std.sys.Stdio.` to discover available operations, or `message.` to see
string methods after `let message = "Hello"`. Select a suggestion to see its
signature and any documentation from the source.

**Status:** Experimental, installed from source as a Zed development extension.
Tested on Linux with Zed 1.34.0 and Blood 0.0.28. Blood is in pre-alpha, so
other compiler and standard library versions may behave differently.

## What works

| Feature | What you can do |
| --- | --- |
| Language support | Highlight Blood syntax, match brackets, indent code, toggle comments, and navigate the outline. |
| Completion | Browse standard library and project namespaces, local variables, parameters, struct fields, and methods. |
| Context-aware suggestions | See fields still missing from a struct initializer, services in `needs`, and variables visible in the current scope. |
| Signatures and docs | Inspect function parameters, return types, and `///` documentation while typing a call. |
| Diagnostics | See compiler errors as you edit, including missing services and type errors. |
| Navigation | Hover over symbols, jump to definitions, search document and workspace symbols, and fold code. |
| Snippets | Expand nine templates for common Blood constructs. |
| Optional tasks | Build, run, and test a Blood project from Zed's task picker. |

## Installation (Linux)

You'll need [Zed](https://zed.dev/download), Git, Clang 16+, and
[Rust via rustup](https://rustup.rs/). Install the
[Blood CLI](https://github.com/anomalyco/blood#get-started) for diagnostics,
hover, navigation, and project commands. The prebuilt CLI is enough.

### 1. Clone and run the installer

```sh
git clone https://github.com/the-architect-2030/blood-zed.git
cd blood-zed
./install.sh
```

The first install needs internet access. The script fetches the pinned
[Tree-sitter grammar](https://github.com/anomalyco/tree-sitter-blood) into
`grammars/blood/`, adds Rust's `wasm32-wasip2` target if needed, and builds
`~/.local/bin/blood-completion`. It installs [tasks.json](tasks.json) only
if you don't already have a Zed tasks file. Run it as your normal user.

### 2. Load the extension in Zed

1. If you previously installed the separate **Blood** syntax extension,
   uninstall it first so only one extension registers `.blood` files.
2. Press **Ctrl+Shift+P** and run **zed: install dev extension**.
3. Select the **`blood-zed` folder** containing `extension.toml` and wait
   for Zed to finish building the extension.

Keep `blood-zed` in place. Zed links to this folder. To update, run
`git pull` and `./install.sh` here, then rebuild the dev extension in Zed
and restart the language servers.

### 3. Check that it works

Open a folder containing `package.blood` in Zed. If you need a sample
project, run `blood new hello` in a separate directory and open `hello/`.

Open `main.blood`. Inside `main`, type `std.sys.Stdio.` and press
**Ctrl+Space**. You should see `write_out` with its signature and documentation.
Both servers start automatically when Zed opens a Blood file.

## Everyday use

| Action | Default Linux shortcut |
| --- | --- |
| Show completions | **Ctrl+Space** |
| Show signature help inside a call | **Ctrl+I** |
| Move to the next snippet placeholder | **Tab** |
| Open the task picker | **Alt+Shift+T** |

### Snippets

Type a prefix and select its [snippet](snippets/blood.json) from the
completion menu.

| Prefix | Expands to |
| --- | --- |
| `ns` | Namespace declaration |
| `main` | Entry point with standard output and I/O error handling |
| `out` | `std.sys.Stdio.write_out` call with a newline |
| `fn` | Function with a parameter and return type |
| `test` | Named test with an assertion |
| `struct`, `enum` | Struct or enum declaration |
| `for` | Range loop |
| `match` | `Option` match with `.Some` and `.None` arms |

### Build, run, and test

If you already had a Zed tasks file, the installer leaves it alone. Merge
the entries from [tasks.json](tasks.json) into `~/.config/zed/tasks.json`
or the project's `.zed/tasks.json` to enable them.

With a saved `.blood` file active, open the task picker and choose
**Blood: Build**, **Blood: Run**, or **Blood: Test**. Each command runs in the
active file's directory and requires `blood` on the terminal's `PATH`.

## How it works and current limits

- `blood lsp --stdio` is Blood's own language server. It handles diagnostics,
  hover, definitions, symbols, and folding.
- [`blood-completion`](completion/) is a Rust language server. It uses a
  bundled index of standard library signatures and documentation, parses
  the nearest Blood package with Tree-sitter, and tracks unsaved editor text.
  The index is a snapshot and can differ from your installed compiler.

Completion infers types from syntax and declarations. It can miss methods
from traits, generic substitutions, generated definitions, and dependencies
outside the scanned package. The compiler has the final say on whether a
call is valid. Restart the completion server to pick up changes made outside
Zed to unopened files.

## Roadmap

The following features are still open:

### Phase 3: Editing and navigation

- [ ] Find all references to a symbol
- [ ] Rename symbols safely across files
- [ ] Show inlay hints for inferred types and parameters
- [ ] Offer code actions and quick fixes for diagnostics
- [ ] Add semantic highlighting alongside syntax highlighting

### Phase 4: Development tools and distribution

- [ ] Format Blood files on demand and on save
- [ ] Integrate a debugger with breakpoint and stepping support
- [ ] Discover and run individual tests from the editor
- [ ] Measure and improve indexing and completion performance on large projects
- [ ] Package the extension and prebuilt completion server for simpler installation

## Troubleshooting

| Problem | What to check |
| --- | --- |
| Cargo cannot find `parser.c` or `scanner.c` | Run `./install.sh` from this repository. Check Git's network access to the grammar repository. |
| Zed shows plain text | Check that **Blood Tools** is installed and the language selector says **Blood**. |
| Highlighting works but completions are missing | Check that `~/.local/bin/blood-completion` is executable and that an older binary isn't first on `PATH`. Restart the language servers after upgrading. |
| Completions work but diagnostics are missing | Run `blood check` in the package directory. Zed looks for `blood` on `PATH`, then in `~/.blood/bin/`. |
| The build or run tasks are missing | Add the task entries separately and select a saved file so Zed can resolve `$ZED_DIRNAME`. |

## Developer checks

After building the completion server, run its Rust tests from the repository root:

```sh
cargo test --locked --release --manifest-path completion/Cargo.toml
```

The optional end-to-end checks require Node.js and the Blood CLI. They
create and clean up temporary packages:

```sh
node verify.mjs native
node verify.mjs
node verify-tasks.mjs
```

The language server checks edit the sample document in memory. The task
check builds a temporary package using the snippet defaults and runs all
three commands.

## Maintaining the standard library index

Only maintainers refreshing the bundled snapshot need a Blood source tree.
After running the installer, regenerate the index from the desired `std/`
directory, then rebuild and test before committing it:

```sh
completion/target/release/blood-completion --export-std /path/to/blood/std > completion/std.jsonl.new &&
  mv completion/std.jsonl.new completion/std.jsonl
./install.sh
node verify.mjs
```

## Credits

The [language configuration and queries](languages/blood/) and the public
signatures and documentation in the bundled index come from
[Blood at fe239e7](https://github.com/anomalyco/blood/tree/fe239e7b18597ebe7827a730fe02df67d02a21d3).
The parser comes from
[tree-sitter-blood at 5386830](https://github.com/anomalyco/tree-sitter-blood/tree/53868306130cb4039580b2d12bf9d57684f93ab8).
These upstream materials are copyright 2026 Anomaly and distributed under
the [MIT license](LICENSE-BLOOD).

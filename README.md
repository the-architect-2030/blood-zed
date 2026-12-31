# Blood Tools for Zed

Blood Tools adds **autocomplete, signature help, and compiler diagnostics** to
the [Blood programming language](https://github.com/anomalyco/blood) in
[Zed](https://zed.dev/). It works alongside Blood's official syntax extension.

Type `std.sys.Stdio.` to discover available operations, or `message.` to see
string methods after `let message = "Hello"`. Select a suggestion to see its
signature and any documentation from the source.

**Status:** Experimental, installed from source as a Zed development extension.
Tested on Linux with Zed 1.34.0 and Blood 0.0.28. Blood is in pre-alpha, so
other compiler and standard library versions may behave differently.

## What works

| Feature | What you can do |
| --- | --- |
| Completion | Browse standard library and project namespaces, local variables, parameters, struct fields, and methods. |
| Context-aware suggestions | See fields still missing from a struct initializer, services in `needs`, and variables visible in the current scope. |
| Signatures and docs | Inspect function parameters, return types, and `///` documentation while typing a call. |
| Diagnostics | See compiler errors as you edit, including missing services and type errors. |
| Navigation | Hover over symbols, jump to definitions, search document and workspace symbols, and fold code. |
| Snippets | Expand nine templates for common Blood constructs. |
| Optional tasks | Build, run, and test a Blood project from Zed's task picker. |

## Installation (Linux)

You'll install two extensions. The **official Blood extension** supplies the
language definition, syntax highlighting, indentation, and Tree-sitter parser.
**Blood Tools** starts the language servers and supplies snippets.

### 1. Install the prerequisites

Install [Zed](https://zed.dev/download), [Blood](https://github.com/anomalyco/blood#get-started),
Git, Clang 16 or newer, and [Rust via rustup](https://rustup.rs/). Check that
the tools are available in your terminal and install Zed's WebAssembly target:

```sh
blood --version
clang --version
cargo --version
rustup target add wasm32-wasip2
```

### 2. Get both source directories

Use **Code → Download ZIP** on this GitHub page and extract it, or clone
this repository using the URL under **Code**. Open a terminal in the
extracted or cloned directory, where you can see `extension.toml`.

Run the following commands **from that directory** to put Blood beside it
and select the revision used for testing:

```sh
git clone https://github.com/anomalyco/blood.git ../blood
git -C ../blood checkout --detach fe239e7b18597ebe7827a730fe02df67d02a21d3
```

If you already have a Blood checkout, skip both commands and point the build
at it with `export BLOOD_SOURCE=/absolute/path/to/blood`. Use that checkout
in the next step.

### 3. Install the official Blood extension first

1. In Zed, press **Ctrl+Shift+P** to open the command palette.
2. Run **zed: install dev extension**.
3. Select `editors/zed/` **inside the Blood checkout**.
4. Wait for Zed to finish. This downloads the parser that the completion
   server needs to compile.

### 4. Build and install Blood Tools

Back in the terminal at the root of **this repository**, run:

```sh
cargo build --locked --release --manifest-path completion/Cargo.toml
mkdir -p "$HOME/.local/bin"
install -m 755 completion/target/release/blood-completion "$HOME/.local/bin/blood-completion"
```

In Zed, run **zed: install dev extension** again. This time select **the
directory containing this README and `extension.toml`**. Zed builds the
WebAssembly extension and registers both language servers.

Keep both source directories in place. Zed links to the development
extensions, and `blood-completion` reads the Blood checkout's `std/`
directory at startup.

### 5. Check that it works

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

Zed loads tasks separately from extensions. To enable them for one project,
copy [tasks.json](tasks.json) to `.zed/tasks.json` in that project. To use
them across projects, use `~/.config/zed/tasks.json` instead. **If the file
already exists, merge the three entries into its array** to keep your tasks.

With a saved `.blood` file active, open the task picker and choose
**Blood: Build**, **Blood: Run**, or **Blood: Test**. Each command runs in the
active file's directory and requires `blood` on the terminal's `PATH`.

## How it works and current limits

- `blood lsp --stdio` is Blood's own language server. It handles diagnostics,
  hover, definitions, symbols, and folding.
- [`blood-completion`](completion/) is a separate Rust language server.
  It parses the standard library and the nearest Blood package with
  Tree-sitter, then uses unsaved editor text for open files.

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
| Cargo cannot find `parser.c` or `scanner.c` | Finish step 3. Both files should be under `editors/zed/grammars/blood/src/` in the Blood checkout. |
| Zed shows plain text | Check that the official extension is installed and the language selector says **Blood**. |
| Highlighting works but completions are missing | Confirm that `~/.local/bin/blood-completion` is executable and the Blood checkout still contains `std/`. Restart Zed after moving or rebuilding the server. |
| Completions work but diagnostics are missing | Run `blood check` in the package directory. Zed looks for `blood` on `PATH`, then in `~/.blood/bin/`. |
| The build or run tasks are missing | Add the task entries separately and select a saved file so Zed can resolve `$ZED_DIRNAME`. |

## Developer checks

After building the completion server, run its Rust tests from the repository root:

```sh
cargo test --locked --release --manifest-path completion/Cargo.toml
```

The optional end-to-end checks require Node.js. They expect a sample Blood
package at `../test_0/` and a writable temporary directory for the task check:

```sh
test -f ../test_0/main.blood || (cd .. && blood new test_0)
mkdir -p /tmp/opencode
node verify.mjs native
node verify.mjs
node verify-tasks.mjs
```

The language server checks edit the sample document in memory. The task
check builds a temporary package using the snippet defaults and runs all
three commands.

mod compat;
mod format;
mod index;
mod manifest;
mod query;
mod refactor;
mod syntax;

use index::{read_source, scan_sources, source_file, SourceFile, Symbols};
use lsp_server::{Connection, Message, Notification, Response};
use lsp_types::{
    DidChangeTextDocumentParams, DidCloseTextDocumentParams, DidOpenTextDocumentParams, Position,
    TextDocumentPositionParams, Url,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Clone)]
struct Document {
    text: String,
    project: PathBuf,
}

#[derive(Default)]
struct Project {
    files: BTreeMap<PathBuf, SourceFile>,
}

struct Server {
    std: Symbols,
    projects: BTreeMap<PathBuf, Project>,
    documents: BTreeMap<Url, Document>,
    parser: tree_sitter::Parser,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DocPos {
    text_document: lsp_types::TextDocumentIdentifier,
    position: Position,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DocParams {
    text_document: lsp_types::TextDocumentIdentifier,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReferencesParams {
    text_document: lsp_types::TextDocumentIdentifier,
    position: Position,
    #[serde(default)]
    context: ReferencesContext,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReferencesContext {
    #[serde(default = "default_true")]
    include_declaration: bool,
}

impl Default for ReferencesContext {
    fn default() -> Self {
        Self {
            include_declaration: true,
        }
    }
}

fn default_true() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RenameParams {
    text_document: lsp_types::TextDocumentIdentifier,
    position: Position,
    new_name: String,
}

fn project_dir(file: &Path) -> Option<PathBuf> {
    file.ancestors()
        .skip(1)
        .find(|p| p.join("package.blood").is_file() || p.join("workspace.blood").is_file())
        .map(Path::to_owned)
}

fn project_root_for_file(file: &Path) -> PathBuf {
    project_dir(file)
        .or_else(|| file.parent().map(Path::to_owned))
        .unwrap_or_default()
}

impl Server {
    fn update(&mut self, uri: Url, text: String) {
        let Ok(file) = uri.to_file_path() else { return };
        let root = project_dir(&file);
        // A standalone buffer should never trigger an unbounded scan of its parent.
        let project = root.clone().unwrap_or_else(|| file.clone());
        let data = self
            .projects
            .entry(project.clone())
            .or_insert_with(|| Project {
                files: root.as_ref().map(|p| scan_sources(p)).unwrap_or_default(),
            });
        data.files
            .insert(file, source_file(&mut self.parser, text.clone()));
        self.documents.insert(uri, Document { text, project });
    }

    fn notify(&mut self, n: Notification) -> Result<(), serde_json::Error> {
        match n.method.as_str() {
            "textDocument/didOpen" => {
                let p: DidOpenTextDocumentParams = serde_json::from_value(n.params)?;
                self.update(p.text_document.uri, p.text_document.text);
            }
            "textDocument/didChange" => {
                let p: DidChangeTextDocumentParams = serde_json::from_value(n.params)?;
                if let Some(change) = p
                    .content_changes
                    .into_iter()
                    .last()
                    .filter(|c| c.range.is_none())
                {
                    self.update(p.text_document.uri, change.text);
                }
            }
            "textDocument/didClose" => {
                let p: DidCloseTextDocumentParams = serde_json::from_value(n.params)?;
                let uri = p.text_document.uri;
                if let Some(doc) = self.documents.remove(&uri) {
                    let file = uri.to_file_path().unwrap();
                    if !self
                        .documents
                        .values()
                        .any(|other| other.project == doc.project)
                    {
                        self.projects.remove(&doc.project);
                    } else if let Some(project) = self.projects.get_mut(&doc.project) {
                        project.files.remove(&file);
                        if let Some(source) = read_source(&mut self.parser, &file) {
                            project.files.insert(file, source);
                        }
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn document_files(
        &self,
        uri: &Url,
    ) -> Option<(&Document, PathBuf, &BTreeMap<PathBuf, SourceFile>)> {
        let doc = self.documents.get(uri)?;
        let file = uri.to_file_path().ok()?;
        let files = &self.projects.get(&doc.project)?.files;
        Some((doc, file, files))
    }

    fn sources<'a>(
        files: &'a BTreeMap<PathBuf, SourceFile>,
        file: &Path,
        std: &'a Symbols,
    ) -> Vec<&'a Symbols> {
        files
            .get(file)
            .into_iter()
            .map(|f| &f.symbols)
            .chain(
                files
                    .iter()
                    .filter(|(k, _)| k.as_path() != file)
                    .map(|(_, v)| &v.symbols),
            )
            .chain([std])
            .collect()
    }

    fn completion(&self, params: &Value, signature: bool) -> Result<Value, String> {
        let p: TextDocumentPositionParams =
            serde_json::from_value(params.clone()).map_err(|e| e.to_string())?;
        let uri = p.text_document.uri;
        let (doc, file, files) = self.document_files(&uri).ok_or("Document is not open")?;
        if !signature && manifest::is_manifest(Some(&file), &doc.text) {
            let at = syntax::offset(&doc.text, p.position).unwrap_or(0);
            let workspace = manifest::is_workspace(Some(&file), &doc.text);
            return Ok(Value::Array(
                manifest::complete(&doc.text, at, workspace).unwrap_or_default(),
            ));
        }
        let sources = Self::sources(files, &file, &self.std);
        let mut parser = syntax::parser();
        Ok(
            query::answer(&mut parser, &doc.text, p.position, sources, signature)
                .unwrap_or(json!([])),
        )
    }

    fn references(&self, params: &Value) -> Result<Value, String> {
        let p: ReferencesParams =
            serde_json::from_value(params.clone()).map_err(|e| e.to_string())?;
        let uri = p.text_document.uri;
        let (doc, file, files) = self.document_files(&uri).ok_or("Document is not open")?;
        let mut parser = syntax::parser();
        refactor::references(
            &mut parser,
            files,
            &self.std,
            &file,
            &doc.text,
            p.position,
            p.context.include_declaration,
        )
    }

    fn prepare_rename(&self, params: &Value) -> Result<Value, String> {
        let p: DocPos = serde_json::from_value(params.clone()).map_err(|e| e.to_string())?;
        let uri = p.text_document.uri;
        let (doc, file, files) = self.document_files(&uri).ok_or("Document is not open")?;
        refactor::prepare_rename(files, &self.std, &file, &doc.text, p.position)
    }

    fn rename(&self, params: &Value) -> Result<Value, String> {
        let p: RenameParams = serde_json::from_value(params.clone()).map_err(|e| e.to_string())?;
        let uri = p.text_document.uri;
        let (doc, file, files) = self.document_files(&uri).ok_or("Document is not open")?;
        refactor::rename(files, &self.std, &file, &doc.text, p.position, &p.new_name)
    }

    fn inlay_hints(&self, params: &Value) -> Result<Value, String> {
        let p: DocParams = serde_json::from_value(params.clone()).map_err(|e| e.to_string())?;
        let uri = p.text_document.uri;
        let (doc, file, files) = self.document_files(&uri).ok_or("Document is not open")?;
        let sources = Self::sources(files, &file, &self.std);
        let mut parser = syntax::parser();
        Ok(Value::Array(query::inlay_hints(
            &mut parser,
            &doc.text,
            sources,
        )))
    }

    fn code_actions(&self, params: &Value) -> Result<Value, String> {
        let p: DocParams = serde_json::from_value(params.clone()).map_err(|e| e.to_string())?;
        let uri = p.text_document.uri;
        let (doc, _, _) = self.document_files(&uri).ok_or("Document is not open")?;
        Ok(refactor::code_actions(&doc.text, &uri, params))
    }

    fn semantic_tokens(&self, params: &Value) -> Result<Value, String> {
        let p: DocParams = serde_json::from_value(params.clone()).map_err(|e| e.to_string())?;
        let uri = p.text_document.uri;
        let (doc, file, files) = self.document_files(&uri).ok_or("Document is not open")?;
        Ok(refactor::semantic_tokens(
            &doc.text, files, &file, &self.std,
        ))
    }

    fn formatting(&self, params: &Value) -> Result<Value, String> {
        let p: DocParams = serde_json::from_value(params.clone()).map_err(|e| e.to_string())?;
        let uri = p.text_document.uri;
        let (doc, _, _) = self.document_files(&uri).ok_or("Document is not open")?;
        Ok(format::formatting_edits(&doc.text, &uri))
    }

    fn code_lenses(&self, params: &Value) -> Result<Value, String> {
        let p: DocParams = serde_json::from_value(params.clone()).map_err(|e| e.to_string())?;
        let uri = p.text_document.uri;
        let (doc, file, files) = self.document_files(&uri).ok_or("Document is not open")?;
        Ok(refactor::code_lenses(&doc.text, &uri, files, &file))
    }

    fn execute_command(
        &self,
        params: &Value,
        sender: impl Fn(Message) + Send + 'static,
    ) -> Result<Value, String> {
        let command = params.get("command").and_then(Value::as_str).unwrap_or("");
        if command != "blood.runTest" {
            return Err(format!("Unsupported command: {command}"));
        }
        let arg = params
            .pointer("/arguments/0")
            .cloned()
            .unwrap_or(Value::Null);
        let file = arg.get("file").and_then(Value::as_str).map(PathBuf::from);
        let name = arg
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let Some(file) = file else {
            return Err("Missing test file".into());
        };
        let cwd = project_root_for_file(&file);
        // Run in the background so the editor stays responsive; report the
        // verdict through a standard LSP message.
        std::thread::spawn(move || {
            let output = Command::new("blood")
                .args(["test", "-k", &name])
                .current_dir(&cwd)
                .output();
            let (kind, message) = match output {
                Ok(out) if out.status.success() => {
                    let text = String::from_utf8_lossy(&out.stdout);
                    (3, format!("Blood test '{name}' passed\n{}", text.trim()))
                }
                Ok(out) => {
                    let text = String::from_utf8_lossy(&out.stdout);
                    let err = String::from_utf8_lossy(&out.stderr);
                    (
                        1,
                        format!("Blood test '{name}' failed\n{}{}", text.trim(), err.trim()),
                    )
                }
                Err(e) => (1, format!("Could not run Blood test '{name}': {e}")),
            };
            let notification = Notification {
                method: "window/showMessage".into(),
                params: json!({"type": kind, "message": message.chars().take(4000).collect::<String>()}),
            };
            sender(notification.into());
        });
        Ok(Value::Null)
    }

    fn handle_request(
        &self,
        method: &str,
        params: Value,
        sender: impl Fn(Message) + Send + 'static,
    ) -> Result<Value, (i32, String)> {
        let result = match method {
            "textDocument/completion" => self.completion(&params, false),
            "textDocument/signatureHelp" => self.completion(&params, true),
            "textDocument/references" => self.references(&params),
            "textDocument/prepareRename" => self.prepare_rename(&params),
            "textDocument/rename" => self.rename(&params),
            "textDocument/inlayHint" => self.inlay_hints(&params),
            "textDocument/codeAction" => self.code_actions(&params),
            "textDocument/semanticTokens/full" => self.semantic_tokens(&params),
            "textDocument/formatting" => self.formatting(&params),
            "textDocument/codeLens" => self.code_lenses(&params),
            "workspace/executeCommand" => self.execute_command(&params, sender),
            _ => return Err((-32601, "Unsupported request".into())),
        };
        result.map_err(|e| (-32602, e))
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--format-stdin")) {
        use std::io::Read;
        let mut source = String::new();
        std::io::stdin().read_to_string(&mut source)?;
        print!("{}", format::format_source(&source));
        return Ok(());
    }
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--export-std")) {
        let dir = std::env::args_os()
            .nth(2)
            .ok_or("usage: blood-completion --export-std <std-directory>")?;
        index::export_std(
            Path::new(&dir),
            std::io::BufWriter::new(std::io::stdout().lock()),
        )?;
        return Ok(());
    }
    let (connection, threads) = Connection::stdio();
    connection.initialize(json!({
        "textDocumentSync": {"openClose":true, "change":1, "save":{"includeText":false}},
        "completionProvider":{"triggerCharacters":["."]},
        "signatureHelpProvider":{"triggerCharacters":["(",","]},
        "referencesProvider":true,
        "renameProvider":{"prepareProvider":true},
        "inlayHintProvider":true,
        "codeActionProvider":{"codeActionKinds":["quickfix"]},
        "semanticTokensProvider":{
            "legend":{
                "tokenTypes":["namespace","type","struct","enum","interface","typeParameter","parameter","variable","property","enumMember","function","method","keyword"],
                "tokenModifiers":["declaration","defaultLibrary"]
            },
            "full":true
        },
        "documentFormattingProvider":true,
        "codeLensProvider":{"resolveProvider":false},
        "executeCommandProvider":{"commands":["blood.runTest"]}
    }))?;
    let cwd = std::env::current_dir().unwrap_or_default();
    let mut server = Server {
        std: compat::load(&cwd),
        parser: syntax::parser(),
        projects: BTreeMap::new(),
        documents: BTreeMap::new(),
    };
    for message in &connection.receiver {
        match message {
            Message::Request(req) => {
                if connection.handle_shutdown(&req)? {
                    break;
                }
                let sender = connection.sender.clone();
                let reply = match server.handle_request(&req.method, req.params, move |message| {
                    let _ = sender.send(message);
                }) {
                    Ok(value) => Response::new_ok(req.id, value),
                    Err((code, message)) => Response::new_err(req.id, code, message),
                };
                connection.sender.send(reply.into())?;
            }
            Message::Notification(n) if n.method == "exit" => break,
            Message::Notification(n) => {
                if let Err(e) = server.notify(n) {
                    eprintln!("{e}");
                }
            }
            _ => {}
        }
    }
    drop(connection);
    threads.join()?;
    Ok(())
}

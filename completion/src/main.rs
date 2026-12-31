mod index;
mod query;
mod syntax;

use index::{declarations, read_file, scan, Symbols};
use lsp_server::{Connection, Message, Notification, Response};
use lsp_types::{
    DidChangeTextDocumentParams, DidCloseTextDocumentParams, DidOpenTextDocumentParams,
    TextDocumentPositionParams, Url,
};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

struct Document {
    text: String,
    project: PathBuf,
}

#[derive(Default)]
struct Project {
    files: BTreeMap<PathBuf, Symbols>,
}

struct Server {
    std: Symbols,
    projects: BTreeMap<PathBuf, Project>,
    documents: BTreeMap<Url, Document>,
    parser: tree_sitter::Parser,
}

fn project_dir(file: &Path) -> Option<PathBuf> {
    file.ancestors()
        .skip(1)
        .find(|p| p.join("package.blood").is_file() || p.join("workspace.blood").is_file())
        .map(Path::to_owned)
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
                files: root.map(|p| scan(&p, false)).unwrap_or_default(),
            });
        if let Some(tree) = self.parser.parse(&text, None) {
            data.files
                .insert(file, declarations(tree.root_node(), &text));
        }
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
                        if let Some(symbols) = read_file(&mut self.parser, &file) {
                            project.files.insert(file, symbols);
                        }
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn query(&mut self, p: TextDocumentPositionParams, signature: bool) -> Option<Value> {
        let uri = p.text_document.uri;
        let doc = self.documents.get(&uri)?;
        let file = uri.to_file_path().ok()?;
        let files = &self.projects.get(&doc.project)?.files;
        let sources = files
            .get(&file)
            .into_iter()
            .chain(files.iter().filter(|(k, _)| **k != file).map(|(_, v)| v))
            .chain([&self.std])
            .collect();
        query::answer(&mut self.parser, &doc.text, p.position, sources, signature)
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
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
        "textDocumentSync": {"openClose":true, "change":1},
        "completionProvider":{"triggerCharacters":["."]},
        "signatureHelpProvider":{"triggerCharacters":["(",","]}
    }))?;
    let mut server = Server {
        std: index::standard_library(),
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
                let reply = match req.method.as_str() {
                    "textDocument/completion" | "textDocument/signatureHelp" => {
                        match serde_json::from_value(req.params) {
                            Ok(p) => Response::new_ok(
                                req.id,
                                server.query(p, req.method == "textDocument/signatureHelp"),
                            ),
                            Err(e) => Response::new_err(req.id, -32602, e.to_string()),
                        }
                    }
                    _ => Response::new_err(req.id, -32601, "Unsupported request".into()),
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

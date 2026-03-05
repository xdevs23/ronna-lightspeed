use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{oneshot, Mutex};
use tracing::{debug, info, warn};

pub static LSP_REGISTRY: Lazy<Vec<LspSpec>> = Lazy::new(|| {
    vec![LspSpec {
        cmd: vec!["deno".into(), "lsp".into()],
        filetypes: vec!["ts".into(), "tsx".into(), "js".into(), "jsx".into(), "mts".into(), "mjs".into()],
        root_markers: vec!["deno.json".into(), "deno.jsonc".into(), "deno.lock".into()],
        settings: json!({
            "deno": {
                "enable": true,
                "suggest": {
                    "imports": {
                        "hosts": {
                            "https://deno.land": true
                        }
                    }
                }
            }
        }),
    }]
});

#[derive(Debug, Clone)]
pub struct LspSpec {
    pub cmd: Vec<String>,
    pub filetypes: Vec<String>,
    pub root_markers: Vec<String>,
    pub settings: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Location {
    pub file: String,
    pub line: u32,
    pub character: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocumentSymbol {
    pub name: String,
    pub kind: String,
    pub line: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SymbolInfo {
    pub name: String,
    pub kind: String,
    pub file: String,
    pub line: u32,
    pub character: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InspectResult {
    pub name: String,
    pub kind: String,
    pub file: String,
    pub line: u32,
    pub docs: String,
}

#[derive(Debug, thiserror::Error)]
pub enum LspError {
    #[error("spawn failed: {0}")]
    Spawn(String),
    #[error("io error: {0}")]
    Io(String),
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error("LSP error: {0}")]
    Server(String),
    #[error("timeout")]
    Timeout,
    #[error("process crashed")]
    Crashed,
    #[error("no LSP for file type")]
    NoLsp,
}

struct LspState {
    child: Child,
    stdin: ChildStdin,
    pending: HashMap<u64, oneshot::Sender<Result<Value, LspError>>>,
    next_id: u64,
}

pub struct LspAdapter {
    spec: LspSpec,
    state: Option<Arc<Mutex<LspState>>>,
    server_id: Option<String>,
    workspace: PathBuf,
}

impl LspAdapter {
    pub fn new(spec: LspSpec, workspace: PathBuf) -> Self {
        Self {
            spec,
            state: None,
            server_id: None,
            workspace,
        }
    }

    pub async fn request(&mut self, method: &str, params: Value) -> Result<Value, LspError> {
        let state = self.ensure_running().await?;
        
        let (tx, rx) = oneshot::channel();
        
        {
            let mut guard = state.lock().await;
            let id = guard.next_id;
            guard.next_id += 1;
            guard.pending.insert(id, tx);

            let msg = json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": method,
                "params": params
            });

            let mut line = serde_json::to_string(&msg).map_err(|e| LspError::Protocol(e.to_string()))?;
            line.push('\n');

            guard.stdin.write_all(line.as_bytes()).await
                .map_err(|e| LspError::Io(e.to_string()))?;
            guard.stdin.flush().await
                .map_err(|e| LspError::Io(e.to_string()))?;
        }

        rx.await.map_err(|_| LspError::Crashed)?
    }

    async fn ensure_running(&mut self) -> Result<Arc<Mutex<LspState>>, LspError> {
        if let Some(ref state) = self.state {
            let guard = state.lock().await;
            if guard.child.id().is_some() {
                return Ok(state.clone());
            }
        }

        self.state = None;
        self.server_id = None;

        self.spawn_and_initialize().await
    }

    async fn spawn_and_initialize(&mut self) -> Result<Arc<Mutex<LspState>>, LspError> {
        let program = self.spec.cmd.first().ok_or_else(|| LspError::Spawn("empty command".into()))?;
        let args: Vec<_> = self.spec.cmd.iter().skip(1).map(String::as_str).collect();
        
        let mut child = Command::new(program)
            .args(&args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .env("NO_COLOR", "1")
            .spawn()
            .map_err(|e| LspError::Spawn(format!("failed to spawn {:?}: {e}", self.spec.cmd)))?;

        let stdin = child.stdin.take().ok_or_else(|| LspError::Spawn("no stdin".into()))?;
        let stdout = child.stdout.take().ok_or_else(|| LspError::Spawn("no stdout".into()))?;
        
        if let Some(stderr) = child.stderr.take() {
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if !line.trim().is_empty() {
                        debug!(line, "lsp stderr");
                    }
                }
            });
        }

        let state = Arc::new(Mutex::new(LspState {
            child,
            stdin,
            pending: HashMap::new(),
            next_id: 1,
        }));

        let state_clone = state.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if line.trim().is_empty() {
                    continue;
                }
                
                match serde_json::from_str::<Value>(&line) {
                    Ok(msg) => {
                        if let Some(id) = msg.get("id").and_then(|i| i.as_u64()) {
                            let result = if let Some(error) = msg.get("error") {
                                Err(LspError::Server(error.to_string()))
                            } else {
                                Ok(msg.get("result").cloned().unwrap_or(Value::Null))
                            };
                            
                            let mut guard = state_clone.lock().await;
                            if let Some(tx) = guard.pending.remove(&id) {
                                let _ = tx.send(result);
                            }
                        }
                    }
                    Err(e) => {
                        warn!(line, error = %e, "lsp: unparseable message");
                    }
                }
            }
        });

        let root_uri = format!("file://{}", self.workspace.display());
        let init_params = json!({
            "processId": null,
            "rootUri": root_uri,
            "capabilities": {
                "textDocument": {
                    "completion": {
                        "completionItem": {
                            "snippetSupport": true
                        }
                    },
                    "hover": {
                        "contentFormat": ["plaintext", "markdown"]
                    },
                    "definition": {
                        "linkSupport": true
                    },
                    "references": {},
                    "documentSymbol": {},
                    "signatureHelp": {}
                }
            },
            "initializationOptions": self.spec.settings
        });

        {
            let mut guard = state.lock().await;
            let id = guard.next_id;
            guard.next_id += 1;

            let (tx, rx) = oneshot::channel();
            guard.pending.insert(id, tx);

            let msg = json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "initialize",
                "params": init_params
            });

            let mut line = serde_json::to_string(&msg).map_err(|e| LspError::Protocol(e.to_string()))?;
            line.push('\n');

            guard.stdin.write_all(line.as_bytes()).await
                .map_err(|e| LspError::Io(e.to_string()))?;
            guard.stdin.flush().await
                .map_err(|e| LspError::Io(e.to_string()))?;

            drop(guard);

            let init_result = rx.await.map_err(|_| LspError::Crashed)??;
            
            if let Some(server_info) = init_result.get("serverInfo") {
                if let Some(name) = server_info.get("name").and_then(|n| n.as_str()) {
                    self.server_id = Some(name.to_string());
                    info!(name, "LSP server initialized");
                }
            }
        }

        {
            let mut guard = state.lock().await;
            let msg = json!({
                "jsonrpc": "2.0",
                "method": "initialized",
                "params": {}
            });

            let mut line = serde_json::to_string(&msg).map_err(|e| LspError::Protocol(e.to_string()))?;
            line.push('\n');

            guard.stdin.write_all(line.as_bytes()).await
                .map_err(|e| LspError::Io(e.to_string()))?;
            guard.stdin.flush().await
                .map_err(|e| LspError::Io(e.to_string()))?;
        }

        self.state = Some(state.clone());
        Ok(state)
    }

    pub fn server_id(&self) -> Option<&str> {
        self.server_id.as_deref()
    }
}

pub struct LspManager {
    workspace: PathBuf,
    adapters: HashMap<String, LspAdapter>,
}

impl LspManager {
    pub fn new(workspace: PathBuf) -> Self {
        Self {
            workspace,
            adapters: HashMap::new(),
        }
    }

    pub async fn completions(
        &mut self,
        file: &Path,
        line: u32,
        character: u32,
    ) -> Result<Vec<String>, LspError> {
        let uri = self.file_to_uri(file);
        let adapter = self.get_adapter_for_file(file).await?;
        
        let params = json!({
            "textDocument": { "uri": uri },
            "position": { "line": line, "character": character }
        });

        let result = adapter.request("textDocument/completion", params).await?;
        
        let items = result
            .get("items")
            .and_then(|i| i.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| item.get("label").and_then(|l| l.as_str()).map(String::from))
                    .collect()
            })
            .unwrap_or_default();

        Ok(items)
    }

    pub async fn definition(
        &mut self,
        file: &Path,
        line: u32,
        character: u32,
    ) -> Result<Option<Location>, LspError> {
        let uri = self.file_to_uri(file);
        let adapter = self.get_adapter_for_file(file).await?;
        
        let params = json!({
            "textDocument": { "uri": uri },
            "position": { "line": line, "character": character }
        });

        let result = adapter.request("textDocument/definition", params).await?;
        
        Self::parse_location_result(&result)
    }

    pub async fn hover(
        &mut self,
        file: &Path,
        line: u32,
        character: u32,
    ) -> Result<Option<String>, LspError> {
        let uri = self.file_to_uri(file);
        let adapter = self.get_adapter_for_file(file).await?;
        
        let params = json!({
            "textDocument": { "uri": uri },
            "position": { "line": line, "character": character }
        });

        let result = adapter.request("textDocument/hover", params).await?;
        
        let content = result
            .get("contents")
            .and_then(|c| {
                c.get("value").and_then(|v| v.as_str()).map(String::from)
                    .or_else(|| c.as_str().map(String::from))
            });

        Ok(content)
    }

    pub async fn references(
        &mut self,
        file: &Path,
        line: u32,
        character: u32,
    ) -> Result<Vec<Location>, LspError> {
        let uri = self.file_to_uri(file);
        let adapter = self.get_adapter_for_file(file).await?;
        
        let params = json!({
            "textDocument": { "uri": uri },
            "position": { "line": line, "character": character },
            "context": { "includeDeclaration": true }
        });

        let result = adapter.request("textDocument/references", params).await?;
        
        Self::parse_location_array(&result)
    }

    pub async fn signature(
        &mut self,
        file: &Path,
        line: u32,
        character: u32,
    ) -> Result<Option<String>, LspError> {
        let uri = self.file_to_uri(file);
        let adapter = self.get_adapter_for_file(file).await?;
        
        let params = json!({
            "textDocument": { "uri": uri },
            "position": { "line": line, "character": character }
        });

        let result = adapter.request("textDocument/signatureHelp", params).await?;
        
        let signature = result
            .get("signatures")
            .and_then(|s| s.as_array())
            .and_then(|arr| arr.first())
            .and_then(|sig| sig.get("label"))
            .and_then(|l| l.as_str())
            .map(String::from);

        Ok(signature)
    }

    pub async fn document_symbols(
        &mut self,
        file: &Path,
    ) -> Result<Vec<DocumentSymbol>, LspError> {
        let uri = self.file_to_uri(file);
        let adapter = self.get_adapter_for_file(file).await?;
        
        let params = json!({
            "textDocument": { "uri": uri }
        });

        let result = adapter.request("textDocument/documentSymbol", params).await?;
        
        Self::parse_document_symbols(&result)
    }

    pub async fn workspace_symbol(&mut self, query: &str) -> Result<Vec<SymbolInfo>, LspError> {
        let adapter = self.get_adapter_for_workspace().await?;
        
        let params = json!({
            "query": query
        });

        let result = adapter.request("workspace/symbol", params).await?;
        
        Self::parse_symbol_info(&result)
    }

    pub async fn inspect(&mut self, name: &str) -> Result<Option<InspectResult>, LspError> {
        let symbols = self.workspace_symbol(name).await?;
        
        let symbol = symbols
            .into_iter()
            .find(|s| s.name == name || s.name.ends_with(&format!(".{name}")))
            .ok_or(LspError::NoLsp)?;
        
        let file = PathBuf::from(&symbol.file);
        let uri = self.file_to_uri(&file);
        let adapter = self.get_adapter_for_workspace().await?;
        
        let params = json!({
            "textDocument": { "uri": uri },
            "position": { "line": symbol.line, "character": symbol.character }
        });

        let result = adapter.request("textDocument/hover", params).await?;
        
        let content = result
            .get("contents")
            .and_then(|c| {
                c.get("value").and_then(|v| v.as_str()).map(String::from)
                    .or_else(|| c.as_str().map(String::from))
            });

        Ok(content.map(|docs| InspectResult {
            name: symbol.name,
            kind: symbol.kind,
            file: symbol.file,
            line: symbol.line,
            docs,
        }))
    }

    async fn get_adapter_for_workspace(&mut self) -> Result<&mut LspAdapter, LspError> {
        let dummy = self.workspace.join("_lsp_trigger.ts");
        self.get_adapter_for_file(&dummy).await
    }

    async fn get_adapter_for_file(&mut self, file: &Path) -> Result<&mut LspAdapter, LspError> {
        let spec = self.find_lsp_for_file(file).ok_or(LspError::NoLsp)?;

        let key = spec.cmd.join(" ");
        
        if !self.adapters.contains_key(&key) {
            let adapter = LspAdapter::new(spec.clone(), self.workspace.clone());
            self.adapters.insert(key.clone(), adapter);
        }

        Ok(self.adapters.get_mut(&key).unwrap())
    }

    fn find_lsp_for_file(&self, file: &Path) -> Option<&LspSpec> {
        let ext = file.extension()?.to_str()?.to_string();
        
        LSP_REGISTRY
            .iter()
            .filter(|spec| spec.filetypes.iter().any(|ft| ft == &ext))
            .find(|spec| self.has_root_marker(file, &spec.root_markers))
    }

    fn has_root_marker(&self, file: &Path, markers: &[String]) -> bool {
        let mut current = file;
        
        loop {
            let parent = match current.parent() {
                Some(p) => p,
                None => return false,
            };
            
            for marker in markers {
                if parent.join(marker).exists() {
                    return true;
                }
            }
            
            if parent == self.workspace {
                return false;
            }
            
            current = parent;
        }
    }

    fn file_to_uri(&self, file: &Path) -> String {
        format!("file://{}", file.display())
    }

    fn parse_location_result(value: &Value) -> Result<Option<Location>, LspError> {
        if value.is_null() {
            return Ok(None);
        }
        
        if let Some(arr) = value.as_array() {
            if arr.is_empty() {
                return Ok(None);
            }
            return Ok(Self::parse_location(&arr[0]));
        }
        
        Ok(Self::parse_location(value))
    }

    fn parse_location_array(value: &Value) -> Result<Vec<Location>, LspError> {
        if value.is_null() {
            return Ok(Vec::new());
        }
        
        let arr = value.as_array().ok_or_else(|| LspError::Protocol("expected array".into()))?;
        
        Ok(arr.iter().filter_map(|v| Self::parse_location(v)).collect())
    }

    fn parse_location(value: &Value) -> Option<Location> {
        let uri = value.get("uri")?.as_str()?;
        let range = value.get("range")?;
        let start = range.get("start")?;
        let line = start.get("line")?.as_u64()? as u32;
        let character = start.get("character")?.as_u64()? as u32;
        
        Some(Location {
            file: uri_to_path(uri),
            line,
            character,
        })
    }

    fn parse_document_symbols(value: &Value) -> Result<Vec<DocumentSymbol>, LspError> {
        if value.is_null() {
            return Ok(Vec::new());
        }
        
        let arr = value.as_array().ok_or_else(|| LspError::Protocol("expected array".into()))?;
        
        Ok(arr.iter().filter_map(|item| {
            let name = item.get("name").and_then(|n| n.as_str())?;
            let kind = item.get("kind").and_then(|k| k.as_u64())?;
            let line = item
                .get("range")
                .and_then(|r| r.get("start"))
                .and_then(|s| s.get("line"))
                .and_then(|l| l.as_u64())? as u32;
            
            Some(DocumentSymbol {
                name: name.to_string(),
                kind: kind_to_string(kind),
                line,
            })
        }).collect())
    }

    fn parse_symbol_info(value: &Value) -> Result<Vec<SymbolInfo>, LspError> {
        if value.is_null() {
            return Ok(Vec::new());
        }
        
        let arr = value.as_array().ok_or_else(|| LspError::Protocol("expected array".into()))?;
        
        Ok(arr.iter().filter_map(|item| {
            let name = item.get("name").and_then(|n| n.as_str())?;
            let kind = item.get("kind").and_then(|k| k.as_u64())?;
            
            let (file, line, character) = if let Some(loc) = item.get("location") {
                let uri = loc.get("uri").and_then(|u| u.as_str())?;
                let range = loc.get("range")?;
                let start = range.get("start")?;
                let line = start.get("line").and_then(|l| l.as_u64())? as u32;
                let character = start.get("character").and_then(|c| c.as_u64())? as u32;
                (uri_to_path(uri), line, character)
            } else {
                let uri = item.get("uri").and_then(|u| u.as_str())?;
                let range = item.get("range")?;
                let start = range.get("start")?;
                let line = start.get("line").and_then(|l| l.as_u64())? as u32;
                let character = start.get("character").and_then(|c| c.as_u64())? as u32;
                (uri_to_path(uri), line, character)
            };
            
            Some(SymbolInfo {
                name: name.to_string(),
                kind: kind_to_string(kind),
                file,
                line,
                character,
            })
        }).collect())
    }
}

fn uri_to_path(uri: &str) -> String {
    uri.strip_prefix("file://").unwrap_or(uri).to_string()
}

fn kind_to_string(kind: u64) -> String {
    match kind {
        1 => "file",
        2 => "module",
        3 => "namespace",
        4 => "package",
        5 => "class",
        6 => "method",
        7 => "property",
        8 => "field",
        9 => "constructor",
        10 => "enum",
        11 => "interface",
        12 => "function",
        13 => "variable",
        14 => "constant",
        15 => "string",
        16 => "number",
        17 => "boolean",
        18 => "array",
        22 => "struct",
        23 => "event",
        24 => "operator",
        25 => "type_parameter",
        _ => "unknown",
    }.into()
}

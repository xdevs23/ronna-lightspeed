use std::path::PathBuf;
use std::sync::Arc;

use async_lsp::lsp_types::{
    self, DidOpenTextDocumentParams, HoverContents, HoverParams, MarkedString, Position,
    TextDocumentIdentifier, TextDocumentItem, TextDocumentPositionParams, Url,
};
use serde_json::Value;
use tokio::sync::Mutex;
use tracing::{info, warn};

use crate::store::Store;

use super::lsp::{self, LspManager};

#[async_trait::async_trait]
pub trait ProxyHandler: Send + Sync {
    async fn handle(&self, method: &str, params: Value) -> Result<Value, String>;
}

// --- LSP SDK: agent-facing introspection via position-based hover ---

/// Preamble prepended to the virtual agent document so the LSP resolves `Ronna.*` types.
const AGENT_DOC_PREAMBLE: &str = "";
const AGENT_DOC_PREAMBLE_LINES: u32 = 0;
const AGENT_DOC_FILENAME: &str = "_agent.ts";

struct LspSdkState {
    manager: LspManager,
    sdk_opened: bool,
    agent_doc_version: i32,
    agent_doc_code: Option<String>,
}

#[derive(Clone)]
pub struct LspSdkHandler {
    state: Arc<Mutex<LspSdkState>>,
    workspace: PathBuf,
}

impl LspSdkHandler {
    pub fn new(workspace: PathBuf) -> Self {
        let manager = LspManager::new(workspace.clone());
        Self {
            state: Arc::new(Mutex::new(LspSdkState {
                manager,
                sdk_opened: false,
                agent_doc_version: 0,
                agent_doc_code: None,
            })),
            workspace,
        }
    }

    pub async fn handle(&self, method: &str, params: Value) -> Result<Value, String> {
        match method {
            "lsp.hover" => {
                let line = params["line"]
                    .as_u64()
                    .ok_or("lsp.hover: missing 'line'")?;
                let column = params["column"]
                    .as_u64()
                    .ok_or("lsp.hover: missing 'column'")?;
                let result = self
                    .hover_at_call_site(line as u32, column as u32)
                    .await
                    .map_err(|e| e.to_string())?;
                Ok(result
                    .map(|s| Value::String(s))
                    .unwrap_or(Value::Null))
            }
            _ => Err(format!("unknown lsp method: {method}")),
        }
    }

    /// Open the agent's code as a virtual document in the LSP.
    /// Must be called before execution so hover queries can resolve types.
    pub async fn open_agent_code(&self, code: &str) -> Result<(), lsp::LspError> {
        let mut state = self.state.lock().await;
        self.ensure_sdk_opened(&mut state).await?;

        let full_text = format!("{AGENT_DOC_PREAMBLE}{code}");
        let uri = self.agent_doc_uri()?;

        if state.agent_doc_version > 0 {
            state
                .manager
                .adapter_for_filetype("ts")?
                .notify::<lsp_types::notification::DidCloseTextDocument>(
                    lsp_types::DidCloseTextDocumentParams {
                        text_document: TextDocumentIdentifier { uri: uri.clone() },
                    },
                )
                .await?;
        }

        state.agent_doc_version += 1;
        let version = state.agent_doc_version;
        state
            .manager
            .adapter_for_filetype("ts")?
            .notify::<lsp_types::notification::DidOpenTextDocument>(DidOpenTextDocumentParams {
                text_document: TextDocumentItem {
                    uri,
                    language_id: "typescript".into(),
                    version,
                    text: full_text,
                },
            })
            .await?;

        state.agent_doc_code = Some(code.to_string());
        info!("opened agent code in LSP (version {})", state.agent_doc_version);
        Ok(())
    }

    /// Hover at the argument of an `inspect(...)` call in the agent's code.
    ///
    /// `line` and `column` are 0-based positions in the original agent code
    /// (before preamble offset), as reported by the V8 stack trace.
    async fn hover_at_call_site(
        &self,
        line: u32,
        column: u32,
    ) -> Result<Option<String>, lsp::LspError> {
        let mut state = self.state.lock().await;

        let code = state
            .agent_doc_code
            .as_ref()
            .ok_or_else(|| lsp::LspError::Protocol("no agent code opened in LSP".into()))?
            .clone();

        let source_line = code
            .lines()
            .nth(line as usize)
            .ok_or_else(|| lsp::LspError::Protocol(format!("line {line} out of range (code has {} lines)", code.lines().count())))?;

        let hover_col =
            find_inspect_arg_position(source_line, column).unwrap_or(column);

        let doc_line = line + AGENT_DOC_PREAMBLE_LINES;
        let uri = self.agent_doc_uri()?;

        info!(
            source_line,
            line,
            column,
            hover_col,
            doc_line,
            version = state.agent_doc_version,
            "lsp.hover positioning"
        );

        let adapter = state.manager.adapter_for_filetype("ts")?;
        let hover = adapter
            .request::<lsp_types::request::HoverRequest>(HoverParams {
                text_document_position_params: TextDocumentPositionParams {
                    text_document: TextDocumentIdentifier { uri },
                    position: Position::new(doc_line, hover_col),
                },
                work_done_progress_params: Default::default(),
            })
            .await?;

        info!(hover_raw = ?hover, "lsp.hover raw response");
        let result = extract_hover_content(hover);
        info!(result = ?result, "lsp.hover extracted");
        Ok(result)
    }

    async fn ensure_sdk_opened(&self, state: &mut LspSdkState) -> Result<(), lsp::LspError> {
        if state.sdk_opened {
            return Ok(());
        }

        let sdk_dir = self.workspace.join("sdk");
        let entries = std::fs::read_dir(&sdk_dir)
            .map_err(|e| lsp::LspError::Io(format!("failed to read sdk dir: {e}")))?;

        let adapter = state.manager.adapter_for_filetype("ts")?;

        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("ts") {
                continue;
            }

            let text = std::fs::read_to_string(&path)
                .map_err(|e| lsp::LspError::Io(format!("failed to read {}: {e}", path.display())))?;

            let uri = Url::from_file_path(&path)
                .map_err(|_| lsp::LspError::Protocol("invalid file path".into()))?;

            info!(file = %path.display(), "opening SDK file in LSP");
            adapter
                .notify::<lsp_types::notification::DidOpenTextDocument>(DidOpenTextDocumentParams {
                    text_document: TextDocumentItem {
                        uri,
                        language_id: "typescript".into(),
                        version: 0,
                        text,
                    },
                })
                .await?;
        }

        // Also open the global type declaration
        let dts_path = self.workspace.join("ronna.d.ts");
        if dts_path.exists() {
            let text = std::fs::read_to_string(&dts_path)
                .map_err(|e| lsp::LspError::Io(format!("failed to read ronna.d.ts: {e}")))?;
            let uri = Url::from_file_path(&dts_path)
                .map_err(|_| lsp::LspError::Protocol("invalid file path".into()))?;
            adapter
                .notify::<lsp_types::notification::DidOpenTextDocument>(DidOpenTextDocumentParams {
                    text_document: TextDocumentItem {
                        uri,
                        language_id: "typescript".into(),
                        version: 0,
                        text,
                    },
                })
                .await?;
        }

        state.sdk_opened = true;
        Ok(())
    }

    fn agent_doc_uri(&self) -> Result<Url, lsp::LspError> {
        Url::from_file_path(self.workspace.join(AGENT_DOC_FILENAME))
            .map_err(|_| lsp::LspError::Protocol("invalid workspace path".into()))
    }
}

/// Find the position of the last character of the argument inside `inspect(...)`.
///
/// Given a line like `await Ronna.lsp.inspect(Ronna.store.get)`, returns the
/// column of `t` in `get` — the most specific position for hover.
fn find_inspect_arg_position(line: &str, _call_col: u32) -> Option<u32> {
    let inspect_start = line.find("inspect(")?;
    let arg_start = inspect_start + "inspect(".len();

    let mut depth = 1u32;
    let mut arg_end = arg_start;
    for (i, ch) in line[arg_start..].char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    arg_end = arg_start + i;
                    break;
                }
            }
            _ => {}
        }
    }

    if arg_end <= arg_start {
        return None;
    }

    let arg_text = &line[arg_start..arg_end];
    let trimmed = arg_text.trim_end();
    if trimmed.is_empty() {
        return None;
    }

    Some((arg_start + trimmed.len() - 1) as u32)
}

fn extract_hover_content(hover: Option<lsp_types::Hover>) -> Option<String> {
    hover.and_then(|h| {
        let scalar = match h.contents {
            HoverContents::Scalar(s) => Some(s),
            HoverContents::Markup(m) => Some(MarkedString::String(m.value)),
            HoverContents::Array(arr) => arr.into_iter().next(),
        };
        scalar.map(|s| match s {
            MarkedString::String(s) => s,
            MarkedString::LanguageString(ls) => ls.value,
        })
    })
}

// --- App proxy: routes all SDK proxy calls from the Deno runtime ---

pub struct AppProxyHandler<'a> {
    store: &'a Store,
    conversation_id: i64,
    lsp: LspSdkHandler,
}

impl<'a> AppProxyHandler<'a> {
    pub fn new(store: &'a Store, conversation_id: i64, lsp: LspSdkHandler) -> Self {
        Self {
            store,
            conversation_id,
            lsp,
        }
    }
}

#[async_trait::async_trait]
impl ProxyHandler for AppProxyHandler<'_> {
    async fn handle(&self, method: &str, params: Value) -> Result<Value, String> {
        info!(method, "proxy request");

        match method {
            "store.get" => {
                let key = params["key"]
                    .as_str()
                    .ok_or("store.get: missing 'key' param")?;
                self.store
                    .agent_store_get(self.conversation_id, key.to_string())
                    .await
                    .map(|v| v.unwrap_or(Value::Null))
                    .map_err(|e| e.to_string())
            }

            "store.set" => {
                let key = params["key"]
                    .as_str()
                    .ok_or("store.set: missing 'key' param")?;
                let value = params["value"].clone();
                self.store
                    .agent_store_set(self.conversation_id, key.to_string(), value)
                    .await
                    .map(|_| Value::Null)
                    .map_err(|e| e.to_string())
            }

            "store.delete" => {
                let key = params["key"]
                    .as_str()
                    .ok_or("store.delete: missing 'key' param")?;
                self.store
                    .agent_store_delete(self.conversation_id, key.to_string())
                    .await
                    .map(|_| Value::Null)
                    .map_err(|e| e.to_string())
            }

            "store.list" => self
                .store
                .agent_store_list(self.conversation_id)
                .await
                .map(|entries| {
                    Value::Object(
                        entries
                            .into_iter()
                            .collect::<serde_json::Map<String, Value>>(),
                    )
                })
                .map_err(|e| e.to_string()),

            method if method.starts_with("lsp.") => self.lsp.handle(method, params).await,

            method if method.starts_with("agent.") => {
                warn!(method, "agent proxy not yet implemented");
                Err(format!("{method} not yet implemented"))
            }

            _ => {
                warn!(method, "unknown proxy method");
                Err(format!("unknown proxy method: {method}"))
            }
        }
    }
}

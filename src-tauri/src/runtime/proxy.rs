use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use async_lsp::lsp_types::{
    self, DidOpenTextDocumentParams, HoverContents, HoverParams, MarkedString, Position,
    TextDocumentIdentifier, TextDocumentItem, TextDocumentPositionParams, Url,
};
use serde_json::Value;
use tokio::sync::Mutex;
use tracing::{info, warn};

use pulldown_cmark::{Event, Parser as MdParser};

use crate::search::{SearchQuery, SearchRegistry, SearchResult};
use crate::store::Store;

use super::lsp::{self, LspManager};

/// Response from a proxy handler — either a direct value or a stream subscription.
pub enum ProxyResponse {
    /// Single-shot response.
    Value(Value),
    /// A subscription that yields batches of results on pull.
    Stream(Box<dyn Subscription>),
}

/// A pull-based stream of results. The runtime holds this and serves
/// pull requests by calling `next_batch()`.
#[async_trait::async_trait]
pub trait Subscription: Send {
    /// Fetch the next batch of results. Returns `(results, done)`.
    /// When `done` is true, the subscription is exhausted and will be dropped.
    async fn next_batch(&mut self) -> Result<(Value, bool), String>;
}

#[async_trait::async_trait]
pub trait ProxyHandler: Send + Sync {
    async fn handle(&self, method: &str, params: Value) -> Result<ProxyResponse, String>;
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

// --- Search subscription: pull-based iteration over search results ---

struct SearchSubscription {
    results: Vec<SearchResult>,
    cursor: usize,
    batch_size: usize,
    conversation_id: i64,
    activity_block_id: i64,
    store: Store,
    completed: bool,
}

#[async_trait::async_trait]
impl Subscription for SearchSubscription {
    async fn next_batch(&mut self) -> Result<(Value, bool), String> {
        let end = (self.cursor + self.batch_size).min(self.results.len());
        let batch = &self.results[self.cursor..end];

        for result in batch {
            let _ = self.store.insert_search_result_block(
                self.conversation_id,
                self.activity_block_id,
                result.title.clone(),
                result.url.clone(),
                if result.snippet.is_empty() { None } else { Some(result.snippet.clone()) },
            ).await;
        }

        let value = serde_json::to_value(&batch).map_err(|e| e.to_string())?;
        self.cursor = end;
        let done = self.cursor >= self.results.len();

        if done {
            self.completed = true;
            let _ = self.store.insert_search_complete_block(
                self.conversation_id,
                self.activity_block_id,
            ).await;
        }

        Ok((value, done))
    }
}

impl Drop for SearchSubscription {
    fn drop(&mut self) {
        if !self.completed {
            let store = self.store.clone();
            let conv_id = self.conversation_id;
            let activity_id = self.activity_block_id;
            tokio::spawn(async move {
                let _ = store.insert_search_complete_block(conv_id, activity_id).await;
            });
        }
    }
}

// --- Page state: content type per page, for conversion routing ---

type PageCache = Arc<std::sync::Mutex<HashMap<String, String>>>;

const RAW_CHUNK: usize = 32 * 1024;

/// Streaming text subscription. Receives chunks from a blocking producer
/// task via an mpsc channel. The producer either drives a MimeHandler
/// iterator (converted mode) or reads raw bytes from the FileStream.
struct PageTextSubscription {
    rx: tokio::sync::mpsc::Receiver<Result<String, String>>,
}

#[async_trait::async_trait]
impl Subscription for PageTextSubscription {
    async fn next_batch(&mut self) -> Result<(Value, bool), String> {
        match self.rx.recv().await {
            Some(Ok(chunk)) => Ok((serde_json::json!([chunk]), false)),
            Some(Err(e)) => Err(e),
            None => Ok((Value::Array(vec![]), true)),
        }
    }
}

/// Spawn a blocking producer that drives a MimeHandler iterator,
/// sending chunks through a channel. The handler reads through a
/// SyncFileReader backed by our FileStream.
fn spawn_converted_producer(
    handle: crate::file_store::FileHandle,
) -> tokio::sync::mpsc::Receiver<Result<String, String>> {
    let (tx, rx) = tokio::sync::mpsc::channel(4);

    tokio::task::spawn_blocking(move || {
        let rt = tokio::runtime::Handle::current();
        let iter = match super::web::content_stream(handle, rt) {
            Ok(iter) => iter,
            Err(e) => {
                let _ = tx.blocking_send(Err(e));
                return;
            }
        };

        for chunk in iter {
            if tx.blocking_send(chunk).is_err() {
                break;
            }
        }
    });

    rx
}

/// Spawn a blocking producer for raw byte streaming.
fn spawn_raw_producer(
    file_stream: crate::file_store::FileStream,
) -> tokio::sync::mpsc::Receiver<Result<String, String>> {
    let (tx, rx) = tokio::sync::mpsc::channel(4);
    let rt = tokio::runtime::Handle::current();

    tokio::task::spawn_blocking(move || {
        use std::io::Read;
        let mut reader = super::web::SyncFileReader::new(file_stream, rt);
        let mut buf = vec![0u8; RAW_CHUNK];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let text = String::from_utf8_lossy(&buf[..n]).into_owned();
                    if tx.blocking_send(Ok(text)).is_err() {
                        break;
                    }
                }
                Err(e) => {
                    let _ = tx.blocking_send(Err(format!("read: {e}")));
                    break;
                }
            }
        }
    });

    rx
}


/// Find snippets in markdown content matching `query`, with bidirectional
/// semantic context expansion to sentence boundaries.
///
/// If a snippet is short (< 8 words), expands further to include surrounding
/// structural context (full list items, headings, etc.).
const WINDOW_SIZE: usize = 32 * 1024;

/// Search a content stream using a sliding window. Never holds more than
/// WINDOW_SIZE + one chunk in memory, regardless of document size.
fn streaming_find_snippets(
    iter: super::web::ContentStream,
    query: &str,
) -> Result<Vec<String>, String> {
    let mut window = String::new();
    let mut search_from: usize = 0;
    let mut snippets = Vec::new();
    let mut stream_done = false;
    let mut iter = iter.peekable();

    loop {
        // Fill window from stream until we have enough or stream is done
        while window.len() < WINDOW_SIZE && !stream_done {
            match iter.next() {
                Some(Ok(chunk)) => window.push_str(&chunk),
                Some(Err(e)) => return Err(e),
                None => { stream_done = true; }
            }
        }

        // Search within the window from search_from
        let found = find_snippets(&window[search_from..], query);
        for snippet in &found {
            if !snippets.contains(snippet) {
                snippets.push(snippet.clone());
            }
        }

        if stream_done {
            break;
        }

        // Slide: keep the last half of the window for context overlap
        let drain_to = window.len() / 2;
        if drain_to > 0 {
            let drain_to = snap_to_char_boundary(&window, drain_to, true);
            window.drain(..drain_to);
            search_from = if search_from > drain_to { search_from - drain_to } else { 0 };
        }
    }

    Ok(snippets)
}

fn find_snippets(markdown: &str, query: &str) -> Vec<String> {
    let query_lower = query.to_lowercase();
    let query_chars: Vec<char> = query_lower.chars().collect();
    let mut snippets = Vec::new();

    if query_chars.is_empty() { return snippets; }

    // Search case-insensitively on the original string, tracking byte
    // positions that are valid in the original (not in a lowercased copy,
    // which can have different byte lengths for Unicode characters).
    let chars: Vec<(usize, char)> = markdown.char_indices().collect();
    let lower_chars: Vec<char> = chars.iter().map(|(_, c)| {
        let mut buf = [0u8; 4];
        let s = c.encode_utf8(&mut buf);
        s.to_lowercase().chars().next().unwrap_or(*c)
    }).collect();

    let mut i = 0;
    while i + query_chars.len() <= lower_chars.len() {
        if lower_chars[i..i + query_chars.len()] == query_chars[..] {
            let byte_pos = chars[i].0;
            let match_end = if i + query_chars.len() < chars.len() {
                chars[i + query_chars.len()].0
            } else {
                markdown.len()
            };
            let match_len = match_end - byte_pos;
            let snippet = expand_to_context(markdown, byte_pos, match_len);
            snippets.push(snippet);
            i += query_chars.len();
        } else {
            i += 1;
        }
    }

    snippets
}

/// Count prose words in a markdown fragment by parsing it and collecting only text events.
fn prose_word_count(md: &str) -> usize {
    MdParser::new(md)
        .filter_map(|event| match event {
            Event::Text(text) => Some(text.split_whitespace().count()),
            Event::Code(text) => Some(text.split_whitespace().count()),
            _ => None,
        })
        .sum()
}

/// Check whether a markdown fragment is essentially just a link (no substantial prose).
fn is_link_only(md: &str) -> bool {
    let mut has_link = false;
    let mut text_words = 0usize;
    for event in MdParser::new(md) {
        match event {
            Event::Start(pulldown_cmark::Tag::Link { .. }) => has_link = true,
            Event::Text(t) | Event::Code(t) => text_words += t.split_whitespace().count(),
            _ => {}
        }
    }
    has_link && text_words < 8
}

/// Find the start of the next paragraph after `block_end` in `text`.
/// Returns the range `start..end` of that paragraph, or `None`.
fn next_paragraph(text: &str, block_end: usize) -> Option<std::ops::Range<usize>> {
    let bytes = text.as_bytes();
    // Skip past blank lines
    let mut start = block_end;
    while start < bytes.len() && bytes[start] == b'\n' {
        start += 1;
    }
    if start >= bytes.len() {
        return None;
    }
    // Scan forward for paragraph end
    let mut end = start;
    while end < bytes.len() {
        if end + 1 < bytes.len() && bytes[end] == b'\n' && bytes[end + 1] == b'\n' {
            break;
        }
        if end + 1 < bytes.len() && bytes[end] == b'\n' && bytes[end + 1] == b'#' {
            break;
        }
        end += 1;
    }
    let start = snap_to_char_boundary(text, start, true);
    let end = snap_to_char_boundary(text, end, false);
    Some(start..end)
}

/// Expand a match at `pos` (length `match_len`) bidirectionally to sentence
/// boundaries. If the result is short (< 8 prose words), expand further to
/// structural boundaries (paragraph/block level). If the block is just a link,
/// also include the next paragraph (e.g. accordion question → answer).
fn expand_to_context(text: &str, pos: usize, match_len: usize) -> String {
    let sentence = expand_to_sentences(text, pos, match_len);
    if prose_word_count(&sentence) < 8 {
        let block = expand_to_block(text, pos);
        if is_link_only(&block) {
            // Find where this block ends in the source text
            let block_trimmed = block.trim();
            if let Some(block_start) = text.find(block_trimmed) {
                let block_end = block_start + block_trimmed.len();
                if let Some(next) = next_paragraph(text, block_end) {
                    return format!("{}\n\n{}", block_trimmed, text[next].trim());
                }
            }
        }
        block
    } else {
        sentence
    }
}

/// Snap a byte offset to the nearest valid UTF-8 character boundary.
fn snap_to_char_boundary(text: &str, pos: usize, forward: bool) -> usize {
    if text.is_char_boundary(pos) { return pos; }
    if forward {
        let mut p = pos;
        while p < text.len() && !text.is_char_boundary(p) { p += 1; }
        p
    } else {
        let mut p = pos;
        while p > 0 && !text.is_char_boundary(p) { p -= 1; }
        p
    }
}

/// Expand to sentence boundaries (`. `, `! `, `? `, or newlines).
fn expand_to_sentences(text: &str, pos: usize, match_len: usize) -> String {
    let bytes = text.as_bytes();

    let mut start = pos;
    while start > 0 {
        let b = bytes[start - 1];
        if b == b'\n' { break; }
        if start >= 2 && matches!(bytes[start - 2], b'.' | b'!' | b'?') && b == b' ' { break; }
        start -= 1;
    }

    let mut end = pos + match_len;
    while end < bytes.len() {
        let b = bytes[end];
        if b == b'\n' { break; }
        if matches!(b, b'.' | b'!' | b'?') && end + 1 < bytes.len() && bytes[end + 1] == b' ' {
            end += 1;
            break;
        }
        end += 1;
    }

    let start = snap_to_char_boundary(text, start, true);
    let end = snap_to_char_boundary(text, end, false);
    text[start..end].trim().to_string()
}

/// Expand to the full block (paragraph / list item / section) containing `pos`.
/// Blocks are separated by blank lines or markdown headings.
fn expand_to_block(text: &str, pos: usize) -> String {
    let bytes = text.as_bytes();

    let mut start = pos;
    while start > 0 {
        if start >= 2 && bytes[start - 1] == b'\n' && bytes[start - 2] == b'\n' { break; }
        if bytes[start] == b'#' && (start == 0 || bytes[start - 1] == b'\n') { break; }
        start -= 1;
    }

    let mut end = pos;
    while end < bytes.len() {
        if end + 1 < bytes.len() && bytes[end] == b'\n' && bytes[end + 1] == b'\n' { break; }
        if end + 1 < bytes.len() && bytes[end] == b'\n' && bytes[end + 1] == b'#' { break; }
        end += 1;
    }

    let start = snap_to_char_boundary(text, start, true);
    let end = snap_to_char_boundary(text, end, false);
    text[start..end].trim().to_string()
}

// --- App proxy: routes all SDK proxy calls from the Deno runtime ---

pub struct AppProxyHandler<'a> {
    store: &'a Store,
    conversation_id: i64,
    tool_call_block_id: i64,
    file_store: Arc<crate::file_store::FileStore>,
    fetch_progress: crate::file_store::ProgressMap,
    lsp: LspSdkHandler,
    search_registry: &'a SearchRegistry,
    search_provider_key: Option<String>,
    pages: PageCache,
}

impl<'a> AppProxyHandler<'a> {
    pub fn new(
        store: &'a Store,
        conversation_id: i64,
        tool_call_block_id: i64,
        file_store: Arc<crate::file_store::FileStore>,
        fetch_progress: crate::file_store::ProgressMap,
        lsp: LspSdkHandler,
        search_registry: &'a SearchRegistry,
        search_provider_key: Option<String>,
    ) -> Self {
        Self {
            store,
            conversation_id,
            tool_call_block_id,
            file_store,
            fetch_progress,
            lsp,
            search_registry,
            search_provider_key,
            pages: Arc::new(std::sync::Mutex::new(HashMap::new())),
        }
    }
}

#[async_trait::async_trait]
impl ProxyHandler for AppProxyHandler<'_> {
    async fn handle(&self, method: &str, params: Value) -> Result<ProxyResponse, String> {
        info!(method, "proxy request");

        let value = match method {
            "store.get" => {
                let key = params["key"]
                    .as_str()
                    .ok_or("store.get: missing 'key' param")?;
                self.store
                    .agent_store_get(self.conversation_id, key.to_string())
                    .await
                    .map(|v| v.unwrap_or(Value::Null))
                    .map_err(|e| e.to_string())?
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
                    .map_err(|e| e.to_string())?
            }

            "store.delete" => {
                let key = params["key"]
                    .as_str()
                    .ok_or("store.delete: missing 'key' param")?;
                self.store
                    .agent_store_delete(self.conversation_id, key.to_string())
                    .await
                    .map(|_| Value::Null)
                    .map_err(|e| e.to_string())?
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
                .map_err(|e| e.to_string())?,

            "web.fetch" => {
                let url = params["url"]
                    .as_str()
                    .ok_or("web.fetch: missing 'url' param")?
                    .to_string();

                let activity_block_id = self.store
                    .insert_fetch_activity(self.conversation_id, self.tool_call_block_id, url.clone())
                    .await
                    .map_err(|e| format!("activity insert: {e}"))?;

                let progress_map = Arc::clone(&self.fetch_progress);
                let progress_key = activity_block_id;
                progress_map.insert(progress_key, crate::file_store::FetchProgress {
                    downloaded: 0, total: None,
                });
                let handle = self.file_store.fetch(&url, Some(Box::new(move |dl, total| {
                    progress_map.insert(progress_key, crate::file_store::FetchProgress {
                        downloaded: dl, total,
                    });
                }))).await?;
                let kind = super::web::classify_mime(&handle.mime);

                self.pages.lock().unwrap().insert(handle.id.clone(), handle.mime.clone());

                self.fetch_progress.remove(&activity_block_id);

                let _ = self.store
                    .insert_fetch_complete_block(
                        self.conversation_id,
                        activity_block_id,
                        handle.mime.clone(),
                        handle.filename.clone(),
                        handle.total_size as i64,
                    )
                    .await;

                serde_json::json!({
                    "id": handle.id,
                    "url": url,
                    "title": handle.filename,
                    "contentLength": handle.total_size,
                    "contentType": handle.mime,
                    "kind": kind,
                })
            }

            "web.pageText" => {
                let page_id = params["pageId"]
                    .as_str()
                    .ok_or("web.pageText: missing 'pageId' param")?
                    .to_string();
                let raw = params.get("raw").and_then(|v| v.as_bool()).unwrap_or(false);

                let handle = self.file_store.open(&page_id).await?;

                let rx = if raw {
                    let file_stream = handle.stream().await?;
                    spawn_raw_producer(file_stream)
                } else {
                    spawn_converted_producer(handle)
                };

                return Ok(ProxyResponse::Stream(Box::new(PageTextSubscription { rx })));
            }

            "web.findSnippets" => {
                let page_id = params["pageId"]
                    .as_str()
                    .ok_or("web.findSnippets: missing 'pageId' param")?
                    .to_string();
                let query = params["query"]
                    .as_str()
                    .ok_or("web.findSnippets: missing 'query' param")?
                    .to_string();

                let handle = self.file_store.open(&page_id).await?;

                let query_clone = query.clone();
                let snippets = tokio::task::spawn_blocking(move || {
                    let rt = tokio::runtime::Handle::current();
                    let iter = super::web::content_stream(handle, rt)?;
                    streaming_find_snippets(iter, &query_clone)
                }).await.map_err(|e| format!("spawn_blocking: {e}"))??;

                info!(page_id, query, count = snippets.len(), "web.findSnippets");
                serde_json::to_value(&snippets).map_err(|e| e.to_string())?
            }

            "web.search" => {
                let query = params["query"]
                    .as_str()
                    .ok_or("web.search: missing 'query' param")?
                    .to_string();

                let provider_key = self.search_provider_key.as_deref()
                    .ok_or("web.search: no search provider selected")?;

                info!(provider = %provider_key, query = %query, "web.search: querying");

                let activity_block_id = self.store
                    .insert_search_activity(self.conversation_id, self.tool_call_block_id, query.clone())
                    .await
                    .map_err(|e| format!("activity insert: {e}"))?;

                let results = self
                    .search_registry
                    .search(
                        provider_key,
                        SearchQuery { text: query, max_results: None },
                    )
                    .await
                    .map_err(|e| e.to_string())?;

                return Ok(ProxyResponse::Stream(
                    Box::new(SearchSubscription {
                        results,
                        cursor: 0,
                        batch_size: 1,
                        conversation_id: self.conversation_id,
                        activity_block_id,
                        store: self.store.clone(),
                        completed: false,
                    }),
                ));
            }

            method if method.starts_with("lsp.") => {
                self.lsp.handle(method, params).await?
            }

            _ => {
                warn!(method, "unknown proxy method");
                return Err(format!("unknown proxy method: {method}"));
            }
        };

        Ok(ProxyResponse::Value(value))
    }
}

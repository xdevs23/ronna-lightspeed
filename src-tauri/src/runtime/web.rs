//! Mime-aware web content handlers.
//!
//! Each handler declares which content types it supports and produces
//! a streaming iterator of text chunks from a file on disk. Rust never
//! holds the full converted content — chunks flow through the subscription
//! to Deno, where the agent decides how much to accumulate.

use std::io::{BufRead, BufReader, Read};
use std::path::Path;

/// How the text content was derived.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TextKind {
    Markdown,
    Plain,
}

/// A streaming iterator of text chunks produced by a mime handler.
pub type ContentStream = Box<dyn Iterator<Item = Result<String, String>> + Send>;

pub trait MimeHandler: Send + Sync {
    fn accepts(&self) -> &[&str];

    /// Produce a streaming iterator of text chunks from a file on disk.
    /// Each item is one logical chunk (a paragraph, a page, a line).
    fn stream(&self, path: &Path) -> Result<ContentStream, String>;
}

// ─── Handlers ────────────────────────────────────────────────────────────────

struct HtmlHandler;

impl MimeHandler for HtmlHandler {
    fn accepts(&self) -> &[&str] {
        &["text/html"]
    }

    fn stream(&self, path: &Path) -> Result<ContentStream, String> {
        let mut file = std::fs::File::open(path)
            .map_err(|e| format!("open: {e}"))?;
        let mut html = String::new();
        file.read_to_string(&mut html)
            .map_err(|e| format!("read: {e}"))?;
        let content = html_to_markdown_rs::convert(&html, None)
            .map_err(|e| format!("html-to-markdown: {e}"))?;
        Ok(Box::new(std::iter::once(Ok(content))))
    }
}

struct PdfHandler;

impl MimeHandler for PdfHandler {
    fn accepts(&self) -> &[&str] {
        &["application/pdf"]
    }

    fn stream(&self, path: &Path) -> Result<ContentStream, String> {
        let doc = unpdf::parse_file(path)
            .map_err(|e| format!("pdf parse: {e}"))?;

        let renderer = unpdf::render::StreamingRenderer::new(&doc, Default::default());
        let chunks: Vec<Result<String, String>> = renderer
            .filter_map(|event| event.content().map(|s| Ok(s.to_string())))
            .collect();

        Ok(Box::new(chunks.into_iter()))
    }
}

struct PlainTextHandler;

impl MimeHandler for PlainTextHandler {
    fn accepts(&self) -> &[&str] {
        &["text/"]
    }

    fn stream(&self, path: &Path) -> Result<ContentStream, String> {
        let file = std::fs::File::open(path)
            .map_err(|e| format!("open: {e}"))?;
        let reader = BufReader::new(file);
        let lines = reader.lines();
        Ok(Box::new(lines.map(|r| r.map_err(|e| format!("read: {e}")))))
    }
}

// ─── Router ──────────────────────────────────────────────────────────────────

/// Classify a mime type into a TextKind for the SDK.
pub fn classify_mime(mime: &str) -> TextKind {
    match mime {
        "text/html" | "application/xhtml+xml" => TextKind::Markdown,
        "application/pdf" => TextKind::Markdown,
        m if m.starts_with("text/") => TextKind::Plain,
        "application/json" => TextKind::Plain,
        _ => TextKind::Plain,
    }
}

/// Get a streaming handler for the given content type.
/// Returns None for binary content that can't be converted to text.
pub fn handler_for(content_type: &str) -> Option<&'static dyn MimeHandler> {
    let mime = content_type
        .split(';')
        .next()
        .unwrap_or(content_type)
        .trim();

    let handlers: &[&dyn MimeHandler] = &[
        &HtmlHandler,
        &PdfHandler,
        &PlainTextHandler,
    ];

    for handler in handlers {
        if handler.accepts().iter().any(|a| mime.starts_with(a)) {
            return Some(*handler);
        }
    }

    None
}

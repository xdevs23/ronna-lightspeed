//! Mime-aware web content handlers.
//!
//! Each handler declares which content types it supports and transforms
//! raw response bytes into a `FetchOutcome`. Three outcome variants:
//!
//! - **Text(Markdown)** — structured text converted to markdown (e.g. HTML).
//! - **Text(Plain)** — unstructured text returned as-is.
//! - **Attachment** — binary content preserved with its mime type for models
//!   that support native attachments. Not yet wired into the provider pipeline.

/// How the text content was derived.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TextKind {
    Markdown,
    Plain,
}

pub enum FetchOutcome {
    Text {
        kind: TextKind,
        title: String,
        content: String,
        content_type: String,
    },

    /// Binary content — cannot be converted to text inline.
    Blob {
        mime: String,
    },
}

pub trait MimeHandler: Send + Sync {
    fn accepts(&self) -> &[&str];
    fn handle(&self, bytes: &[u8], content_type: &str) -> Result<FetchOutcome, String>;
}

// ─── Handlers ────────────────────────────────────────────────────────────────

struct HtmlHandler;

impl MimeHandler for HtmlHandler {
    fn accepts(&self) -> &[&str] {
        &["text/html"]
    }

    fn handle(&self, bytes: &[u8], content_type: &str) -> Result<FetchOutcome, String> {
        let html = String::from_utf8_lossy(bytes);
        let content = html_to_markdown_rs::convert(&html, None)
            .map_err(|e| format!("html-to-markdown failed: {e}"))?;
        let title = extract_title(&content);
        Ok(FetchOutcome::Text {
            kind: TextKind::Markdown,
            title,
            content,
            content_type: content_type.into(),
        })
    }
}

struct PdfHandler;

impl MimeHandler for PdfHandler {
    fn accepts(&self) -> &[&str] {
        &["application/pdf"]
    }

    fn handle(&self, bytes: &[u8], content_type: &str) -> Result<FetchOutcome, String> {
        let doc = unpdf::parse_bytes(bytes)
            .map_err(|e| format!("pdf parse failed: {e}"))?;

        let options = unpdf::render::RenderOptions::default();
        let content = unpdf::render::to_markdown(&doc, &options)
            .map_err(|e| format!("pdf render failed: {e}"))?;

        let title = doc.metadata.title.clone()
            .unwrap_or_default();

        Ok(FetchOutcome::Text {
            kind: TextKind::Markdown,
            title,
            content,
            content_type: content_type.into(),
        })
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

/// Route a response through the appropriate mime handler.
///
/// Known content types go to their handler. Unknown types are checked
/// for binary content — binary is rejected, text passes through as plain.
pub fn route(bytes: &[u8], content_type: &str) -> Result<FetchOutcome, String> {
    let mime = content_type
        .split(';')
        .next()
        .unwrap_or(content_type)
        .trim();

    let handlers: &[&dyn MimeHandler] = &[
        &HtmlHandler,
        &PdfHandler,
    ];

    for handler in handlers {
        if handler.accepts().iter().any(|a| mime.starts_with(a)) {
            return handler.handle(bytes, content_type);
        }
    }

    if is_binary(bytes) {
        return Ok(FetchOutcome::Blob { mime: mime.to_string() });
    }

    let content = String::from_utf8_lossy(bytes).into_owned();
    let title = extract_title(&content);
    Ok(FetchOutcome::Text {
        kind: TextKind::Plain,
        title,
        content,
        content_type: content_type.into(),
    })
}

fn is_binary(bytes: &[u8]) -> bool {
    std::str::from_utf8(&bytes[..bytes.len().min(8192)]).is_err()
}

fn extract_title(text: &str) -> String {
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(heading) = trimmed.strip_prefix("# ") {
            return heading.trim().to_string();
        }
    }
    String::new()
}

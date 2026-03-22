//! Mime-aware web content handlers.
//!
//! Each handler declares which content types it supports and produces
//! a streaming iterator of text chunks from a reader. The reader is
//! backed by the FileStore — reads transparently trigger lazy downloads.
//! Rust never holds the full converted content.

use std::io::{BufRead, BufReader, Read, Seek};

/// How the text content was derived.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TextKind {
    Markdown,
    Plain,
}

/// A streaming iterator of text chunks produced by a mime handler.
pub type ContentStream = Box<dyn Iterator<Item = Result<String, String>> + Send>;

/// A sync reader backed by the FileStore's async FileStream.
/// Uses `Handle::block_on` from a blocking thread to bridge async reads.
pub struct SyncFileReader {
    stream: crate::file_store::FileStream,
    rt: tokio::runtime::Handle,
}

impl SyncFileReader {
    pub fn new(stream: crate::file_store::FileStream, rt: tokio::runtime::Handle) -> Self {
        Self { stream, rt }
    }
}

impl Read for SyncFileReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        use tokio::io::AsyncReadExt;
        self.rt.block_on(self.stream.read(buf))
    }
}

impl Seek for SyncFileReader {
    fn seek(&mut self, pos: std::io::SeekFrom) -> std::io::Result<u64> {
        use tokio::io::AsyncSeekExt;
        self.rt.block_on(self.stream.seek(pos))
    }
}

/// A seekable reader that can be sent across threads.
pub trait ReadSeek: Read + Seek + Send {}
impl<T: Read + Seek + Send> ReadSeek for T {}

pub trait MimeHandler: Send + Sync {
    fn accepts(&self) -> &[&str];
    fn stream(&self, reader: Box<dyn ReadSeek>) -> Result<ContentStream, String>;
}

// ─── Handlers ────────────────────────────────────────────────────────────────

struct HtmlHandler;

impl MimeHandler for HtmlHandler {
    fn accepts(&self) -> &[&str] {
        &["text/html"]
    }

    fn stream(&self, mut reader: Box<dyn ReadSeek>) -> Result<ContentStream, String> {
        let mut html = String::new();
        reader.read_to_string(&mut html)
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

    fn stream(&self, reader: Box<dyn ReadSeek>) -> Result<ContentStream, String> {
        let (tx, rx) = std::sync::mpsc::sync_channel::<Result<String, String>>(4);

        std::thread::spawn(move || {
            let doc = match unpdf::parse_reader(reader) {
                Ok(d) => d,
                Err(e) => {
                    let _ = tx.send(Err(format!("pdf parse: {e}")));
                    return;
                }
            };
            let renderer = unpdf::render::StreamingRenderer::new(&doc, Default::default());
            for event in renderer {
                if let Some(content) = event.content() {
                    tracing::info!(len = content.len(), preview = %&content[..content.len().min(200)], "pdf chunk");
                    if tx.send(Ok(content.to_string())).is_err() {
                        break;
                    }
                }
            }
        });

        Ok(Box::new(rx.into_iter()))
    }
}

struct PlainTextHandler;

impl MimeHandler for PlainTextHandler {
    fn accepts(&self) -> &[&str] {
        &["text/"]
    }

    fn stream(&self, reader: Box<dyn ReadSeek>) -> Result<ContentStream, String> {
        let buf: BufReader<Box<dyn ReadSeek>> = BufReader::new(reader);
        Ok(Box::new(buf.lines().map(|r: Result<String, _>| r.map_err(|e| format!("read: {e}")))))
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

/// Get a handler for the given content type.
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

/// Produce a content stream from a FileHandle. Wires up
/// SyncFileReader → mime handler → ContentStream transparently.
/// Call from `spawn_blocking` — blocks on async reads internally.
pub fn content_stream(
    handle: crate::file_store::FileHandle,
    rt: tokio::runtime::Handle,
) -> Result<ContentStream, String> {
    let file_stream = rt.block_on(handle.stream())
        .map_err(|e| format!("stream: {e}"))?;
    let reader = SyncFileReader::new(file_stream, rt);
    let handler = handler_for(&handle.mime)
        .ok_or_else(|| format!("no handler for: {}", handle.mime))?;
    handler.stream(Box::new(reader))
}

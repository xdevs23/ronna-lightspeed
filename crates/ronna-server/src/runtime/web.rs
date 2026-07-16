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

/// The longest prefix of `text` that is at most `max_bytes` long AND ends on
/// a char boundary — byte-index truncation on multi-byte content panics
/// ("byte index N is not a char boundary"), which killed a live PDF stream
/// thread on a 'ß'.
fn char_boundary_prefix(text: &str, max_bytes: usize) -> &str {
    let mut end = text.len().min(max_bytes);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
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
                    tracing::info!(len = content.len(), preview = %char_boundary_prefix(content, 200), "pdf chunk");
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

#[cfg(test)]
mod tests {
    use super::char_boundary_prefix;

    /// The live crash shape: a 2-byte char ('ß') straddling the byte limit.
    /// The prefix backs off to the boundary instead of panicking.
    #[test]
    fn prefix_backs_off_a_straddled_multibyte_char() {
        // "aß" = [0x61, 0xC3, 0x9F]; limit 2 lands mid-'ß'.
        assert_eq!(char_boundary_prefix("aß", 2), "a");
        assert_eq!(char_boundary_prefix("aß", 3), "aß");
        // A 4-byte char cut at every interior byte.
        for cut in 1..4 {
            assert_eq!(char_boundary_prefix("𝄞", cut), "");
        }
        assert_eq!(char_boundary_prefix("𝄞", 4), "𝄞");
    }

    #[test]
    fn prefix_of_short_or_ascii_text_is_identity() {
        assert_eq!(char_boundary_prefix("short", 200), "short");
        assert_eq!(char_boundary_prefix("", 200), "");
        assert_eq!(char_boundary_prefix("abcdef", 3), "abc");
    }
}

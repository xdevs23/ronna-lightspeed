//! Persistent file store with transparent lazy downloading.
//!
//! Files are stored on disk as sparse files. Consumers call `stream()`
//! on a `FileHandle` to get an `AsyncRead + AsyncSeek`. Reads that hit
//! missing byte ranges transparently spawn download tasks per chunk.
//!
//! Each chunk is an independent tokio task. No locks on the hot path —
//! `DashMap` for the chunk state, `watch` channels for completion signaling.

use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use dashmap::DashMap;
use reqwest::Client;
use tokio::io::{AsyncRead, AsyncSeek, ReadBuf};
use tokio::sync::watch;
use tracing::info;

use crate::store::Store;

const CHUNK_SIZE: u64 = 64 * 1024; // 64 KB
const SMALL_FILE_THRESHOLD: u64 = 512 * 1024; // files under 512 KB download in one shot

// ─── Chunk state ─────────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq)]
enum ChunkState {
    Downloading,
    Ready,
    Failed(String),
}

type ChunkMap = Arc<DashMap<u64, watch::Receiver<ChunkState>>>;

// ─── Progress tracking ──────────────────────────────────────────────────────

#[derive(Debug, Clone, serde::Serialize)]
pub struct FetchProgress {
    pub downloaded: u64,
    pub total: Option<u64>,
}

/// Shared progress map for active downloads, keyed by an opaque tag
/// (the proxy uses the activity_block_id). Entries are inserted on
/// download start and removed on completion.
pub type ProgressMap = Arc<DashMap<i64, FetchProgress>>;

// ─── FileStore ───────────────────────────────────────────────────────────────

pub struct FileStore {
    store: Store,
    files_dir: PathBuf,
    client: Client,
}

impl FileStore {
    pub fn new(store: Store, data_dir: &Path, client: Client) -> std::io::Result<Self> {
        let files_dir = data_dir.join("files");
        std::fs::create_dir_all(&files_dir)?;
        Ok(Self { store, files_dir, client })
    }

    /// Fetch a URL: send GET, store the real Content-Type from the response,
    /// stream the body to disk. The returned FileHandle has the correct mime.
    /// The optional progress callback receives (bytes_written, total_size).
    pub async fn fetch(
        self: &Arc<Self>,
        url: &str,
        on_progress: Option<Box<dyn Fn(u64, Option<u64>) + Send>>,
    ) -> Result<FileHandle, String> {
        let response = self.client.get(url)
            .send().await
            .map_err(|e| format!("GET failed: {e}"))?;

        let content_type = response.headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("application/octet-stream");

        let content_length = response.headers()
            .get(reqwest::header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(-1);

        let headers: Vec<(String, String)> = {
            let mut map = std::collections::HashMap::new();
            for (k, v) in response.headers().iter() {
                if let Ok(v) = v.to_str() {
                    map.insert(k.as_str().to_string(), v.to_string());
                }
            }
            map.into_iter().collect()
        };

        let mime = content_type.split(';').next()
            .unwrap_or(content_type).trim().to_string();
        let filename = extract_filename(url, &headers);
        let id = uuid::Uuid::new_v4().to_string();

        self.store.create_attachment(
            id.clone(), Some(url.into()), filename.clone(),
            mime.clone(), content_length, headers,
        ).await.map_err(|e| format!("DB error: {e}"))?;

        // Stream response body to disk
        let path = self.file_path(&id, &filename);
        let file = tokio::fs::File::create(&path).await
            .map_err(|e| format!("create file: {e}"))?;
        let mut writer = tokio::io::BufWriter::new(file);
        let mut stream = response.bytes_stream();

        use futures::StreamExt;
        use tokio::io::AsyncWriteExt;
        let total = if content_length > 0 { Some(content_length as u64) } else { None };
        let mut written: i64 = 0;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| format!("stream read: {e}"))?;
            writer.write_all(&chunk).await
                .map_err(|e| format!("write: {e}"))?;
            written += chunk.len() as i64;
            if let Some(ref cb) = on_progress {
                cb(written as u64, total);
            }
        }
        writer.flush().await.map_err(|e| format!("flush: {e}"))?;

        if written > 0 {
            self.store.add_attachment_range(id.clone(), 0, written - 1)
                .await.map_err(|e| e.to_string())?;
        }

        info!(id, url, %mime, written, "fetched");

        Ok(FileHandle {
            id, url: Some(url.into()), filename, mime,
            total_size: written as u64,
            store: Arc::clone(self),
            chunks: Arc::new(DashMap::new()),
        })
    }

    pub async fn open(self: &Arc<Self>, id: &str) -> Result<FileHandle, String> {
        let a = self.store.find_attachment(id.into()).await
            .map_err(|e| format!("DB error: {e}"))?
            .ok_or_else(|| format!("file '{id}' not found"))?;

        Ok(FileHandle {
            id: a.id, url: a.url, filename: a.filename, mime: a.mime,
            total_size: a.total_size as u64,
            store: Arc::clone(self),
            chunks: Arc::new(DashMap::new()),
        })
    }

    fn file_path(&self, id: &str, filename: &str) -> PathBuf {
        self.files_dir.join(format!("{id}_{filename}"))
    }
}

// ─── FileHandle ──────────────────────────────────────────────────────────────

pub struct FileHandle {
    pub id: String,
    pub url: Option<String>,
    pub filename: String,
    pub mime: String,
    pub total_size: u64,
    store: Arc<FileStore>,
    chunks: ChunkMap,
}

impl FileHandle {
    /// Get the filesystem path for this file.
    pub fn path(&self) -> std::path::PathBuf {
        self.store.file_path(&self.id, &self.filename)
    }

    pub async fn stream(&self) -> Result<FileStream, String> {
        self.stream_from(0).await
    }

    pub async fn stream_from(&self, offset: u64) -> Result<FileStream, String> {
        let path = self.store.file_path(&self.id, &self.filename);
        let file = tokio::fs::File::open(&path).await
            .map_err(|e| format!("open: {e}"))?;

        let known_size = if self.total_size > 0 { Some(self.total_size) } else { None };
        Ok(FileStream {
            file,
            cursor: offset,
            file_pos: 0,
            total_size: known_size,
            id: self.id.clone(),
            url: self.url.clone(),
            filename: self.filename.clone(),
            file_store: Arc::clone(&self.store),
            chunks: Arc::clone(&self.chunks),
            pending_watch: None,
            seek_pending: offset > 0, // need initial seek if starting from offset
        })
    }
}

async fn download_chunk(
    store: &FileStore,
    id: &str,
    filename: &str,
    url: Option<&str>,
    start: i64,
    end: i64,
    chunks: ChunkMap,
) -> Result<(), String> {
    // Check DB — might already be on disk
    if store.store.has_attachment_range(id.into(), start, end - 1)
        .await.map_err(|e| e.to_string())? {
        return Ok(());
    }

    let url = url.ok_or("no URL — cannot download")?;
    let path = store.file_path(id, filename);

    let accept_ranges = store.store
        .get_attachment_header(id.into(), "accept-ranges".into())
        .await.ok().flatten()
        .map(|v| v != "none")
        .unwrap_or(false);

    let (response, write_offset) = if accept_ranges {
        let range_header = format!("bytes={}-{}", start, end - 1);
        let r = store.client.get(url)
            .header(reqwest::header::RANGE, &range_header)
            .send().await
            .map_err(|e| format!("range fetch: {e}"))?;
        (r, start as u64)
    } else {
        let r = store.client.get(url)
            .send().await
            .map_err(|e| format!("download: {e}"))?;
        (r, 0u64)
    };

    reconcile_mime(store, id, &response).await;

    // Stream body to disk
    use futures::StreamExt;
    use tokio::io::AsyncWriteExt;

    if write_offset == 0 {
        // Full download — create/truncate
        let file = tokio::fs::File::create(&path).await
            .map_err(|e| format!("create file: {e}"))?;
        let mut writer = tokio::io::BufWriter::new(file);
        let mut stream = response.bytes_stream();
        let mut written: i64 = 0;

        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| format!("stream read: {e}"))?;
            writer.write_all(&chunk).await
                .map_err(|e| format!("write: {e}"))?;
            written += chunk.len() as i64;
        }
        writer.flush().await.map_err(|e| format!("flush: {e}"))?;

        if written > 0 {
            store.store.add_attachment_range(id.into(), 0, written - 1)
                .await.map_err(|e| e.to_string())?;
        }

        // Mark all chunks as Ready so no more downloads spawn
        let total_chunks = if written > 0 { (written as u64 + CHUNK_SIZE - 1) / CHUNK_SIZE } else { 0 };
        for i in 0..total_chunks {
            if !chunks.contains_key(&i) {
                let (tx, rx) = watch::channel(ChunkState::Ready);
                chunks.insert(i, rx);
                drop(tx);
            }
        }
    } else {
        // Range download — write at offset into sparse file
        let mut stream = response.bytes_stream();
        let mut offset = write_offset;

        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| format!("stream read: {e}"))?;
            crate::runtime::sparse_file::write_at(&path, offset, &chunk)
                .map_err(|e| format!("write_at: {e}"))?;
            offset += chunk.len() as u64;
        }

        let written = offset - write_offset;
        if written > 0 {
            store.store.add_attachment_range(
                id.into(), start, start + written as i64 - 1,
            ).await.map_err(|e| e.to_string())?;
        }
    }

    Ok(())
}

// ─── FileStream ──────────────────────────────────────────────────────────────

pub struct FileStream {
    file: tokio::fs::File,
    cursor: u64,
    /// The file's actual position — tracks whether we need to seek.
    file_pos: u64,
    /// Known file size from Content-Length, or None if unknown.
    total_size: Option<u64>,
    id: String,
    url: Option<String>,
    filename: String,
    file_store: Arc<FileStore>,
    chunks: ChunkMap,
    /// Watch receiver we're currently waiting on.
    pending_watch: Option<(u64, watch::Receiver<ChunkState>)>,
    /// True when we've called start_seek and need poll_complete before anything else.
    seek_pending: bool,
}

impl FileStream {
    fn chunk_index(&self) -> u64 {
        self.cursor / CHUNK_SIZE
    }

    fn ensure_chunk(&self, chunk_idx: u64) -> watch::Receiver<ChunkState> {
        if let Some(entry) = self.chunks.get(&chunk_idx) {
            return entry.value().clone();
        }

        let file_size = self.total_size.unwrap_or(u64::MAX);
        let is_small = file_size <= SMALL_FILE_THRESHOLD;

        // For small files or unknown size, download everything as chunk 0
        let (start, end) = if is_small || file_size == u64::MAX {
            (0, file_size)
        } else {
            let s = chunk_idx * CHUNK_SIZE;
            (s, ((chunk_idx + 1) * CHUNK_SIZE).min(file_size))
        };

        let (tx, rx) = watch::channel(ChunkState::Downloading);
        self.chunks.insert(chunk_idx, rx.clone());

        let store = Arc::clone(&self.file_store);
        let id = self.id.clone();
        let url = self.url.clone();
        let filename = self.filename.clone();
        let chunks = Arc::clone(&self.chunks);

        tokio::spawn(async move {
            let result = download_chunk(
                &store, &id, &filename, url.as_deref(), start as i64, end as i64, chunks,
            ).await;
            match result {
                Ok(()) => { let _ = tx.send(ChunkState::Ready); }
                Err(e) => { let _ = tx.send(ChunkState::Failed(e)); }
            }
        });

        // Prefetch next chunk only for large files with range support
        if !is_small && file_size != u64::MAX {
            let prefetch_ok = (chunk_idx + 1) * CHUNK_SIZE < file_size;
            if prefetch_ok {
                let _ = self.ensure_chunk(chunk_idx + 1);
            }
        }

        rx
    }
}

impl AsyncRead for FileStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let chunk_idx = self.chunk_index();

        // Are we waiting on a chunk download?
        if let Some((idx, ref rx)) = self.pending_watch {
            if idx == chunk_idx {
                let state = rx.borrow().clone();
                match state {
                    ChunkState::Ready => {
                        self.pending_watch = None;
                    }
                    ChunkState::Failed(e) => {
                        self.pending_watch = None;
                        return Poll::Ready(Err(std::io::Error::new(
                            std::io::ErrorKind::Other, e,
                        )));
                    }
                    ChunkState::Downloading => {
                        let waker = cx.waker().clone();
                        let mut rx_clone = rx.clone();
                        tokio::spawn(async move {
                            let _ = rx_clone.changed().await;
                            waker.wake();
                        });
                        return Poll::Pending;
                    }
                }
            } else {
                self.pending_watch = None;
            }
        }

        // Ensure chunk is available
        let rx = self.ensure_chunk(chunk_idx);
        let state = rx.borrow().clone();
        match state {
            ChunkState::Ready => {
                // Complete any pending seek first
                if self.seek_pending {
                    match Pin::new(&mut self.file).poll_complete(cx) {
                        Poll::Ready(Ok(pos)) => {
                            self.file_pos = pos;
                            self.seek_pending = false;
                        }
                        Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                        Poll::Pending => return Poll::Pending,
                    }
                }

                // Seek only when file position doesn't match cursor
                if self.file_pos != self.cursor {
                    let target = self.cursor;
                    if let Err(e) = Pin::new(&mut self.file).start_seek(std::io::SeekFrom::Start(target)) {
                        return Poll::Ready(Err(e));
                    }
                    self.seek_pending = true;
                    match Pin::new(&mut self.file).poll_complete(cx) {
                        Poll::Ready(Ok(pos)) => {
                            self.file_pos = pos;
                            self.seek_pending = false;
                        }
                        Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                        Poll::Pending => return Poll::Pending,
                    }
                }

                let before = buf.filled().len();
                match Pin::new(&mut self.file).poll_read(cx, buf) {
                    Poll::Ready(Ok(())) => {
                        let read = buf.filled().len() - before;
                        self.cursor += read as u64;
                        self.file_pos += read as u64;
                        Poll::Ready(Ok(()))
                    }
                    other => other,
                }
            }
            ChunkState::Downloading => {
                let waker = cx.waker().clone();
                let mut rx_clone = rx.clone();
                self.pending_watch = Some((chunk_idx, rx));
                tokio::spawn(async move {
                    let _ = rx_clone.changed().await;
                    waker.wake();
                });
                Poll::Pending
            }
            ChunkState::Failed(e) => {
                Poll::Ready(Err(std::io::Error::new(std::io::ErrorKind::Other, e)))
            }
        }
    }
}

impl AsyncSeek for FileStream {
    fn start_seek(mut self: Pin<&mut Self>, position: std::io::SeekFrom) -> std::io::Result<()> {
        match position {
            std::io::SeekFrom::Start(pos) => self.cursor = pos,
            std::io::SeekFrom::End(offset) => {
                let size = self.total_size.ok_or_else(|| {
                    std::io::Error::new(std::io::ErrorKind::Unsupported, "cannot seek from end: unknown file size")
                })?;
                self.cursor = (size as i64 + offset).max(0) as u64;
            }
            std::io::SeekFrom::Current(offset) => {
                self.cursor = (self.cursor as i64 + offset).max(0) as u64;
            }
        }
        self.pending_watch = None;
        // Don't start the actual file seek here — poll_read will handle
        // it when it detects cursor != file_pos.
        Ok(())
    }

    fn poll_complete(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<std::io::Result<u64>> {
        Poll::Ready(Ok(self.cursor))
    }
}

// ─── Helpers ─────────────────────────────────────────────────────────────────

/// Update the attachment's mime from the real GET response Content-Type.
async fn reconcile_mime(store: &FileStore, id: &str, response: &reqwest::Response) {
    let mime = response.headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|ct| ct.split(';').next())
        .map(|m| m.trim().to_string());

    if let Some(mime) = mime {
        if let Err(e) = store.store.update_attachment_mime(id.into(), mime).await {
            tracing::warn!(id, error = %e, "failed to update mime from GET response");
        }
    }
}

fn extract_filename(url: &str, headers: &[(String, String)]) -> String {
    if let Some((_, disp)) = headers.iter().find(|(k, _)| k == "content-disposition") {
        if let Some(start) = disp.find("filename=") {
            let name = disp[start + 9..].trim_matches('"').trim_matches('\'');
            let name = name.split(';').next().unwrap_or(name).trim();
            if !name.is_empty() { return name.to_string(); }
        }
    }
    url.split('/').last().unwrap_or("download")
        .split('?').next().unwrap_or("download")
        .to_string()
}

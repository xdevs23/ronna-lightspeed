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

// ─── Chunk state ─────────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq)]
enum ChunkState {
    Downloading,
    Ready,
    Failed(String),
}

type ChunkMap = Arc<DashMap<u64, watch::Receiver<ChunkState>>>;

// ─── FileStore ───────────────────────────────────────────────────────────────

pub struct FileStore {
    store: Store,
    files_dir: PathBuf,
    client: Client,
}

impl FileStore {
    pub fn new(store: Store, data_dir: &Path) -> std::io::Result<Self> {
        let files_dir = data_dir.join("files");
        std::fs::create_dir_all(&files_dir)?;
        Ok(Self { store, files_dir, client: Client::new() })
    }

    pub async fn create_from_head(
        self: &Arc<Self>,
        url: &str,
    ) -> Result<FileHandle, String> {
        let head = self.client.head(url)
            .send().await
            .map_err(|e| format!("HEAD failed: {e}"))?;

        let content_type = head.headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("application/octet-stream");

        let content_length = head.headers()
            .get(reqwest::header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(-1);

        let headers: Vec<(String, String)> = head.headers().iter()
            .filter_map(|(k, v)| v.to_str().ok().map(|v| (k.as_str().into(), v.into())))
            .collect();

        let mime = content_type.split(';').next()
            .unwrap_or(content_type).trim().to_string();
        let filename = extract_filename(url, &headers);
        let id = uuid::Uuid::new_v4().to_string();

        self.store.create_attachment(
            id.clone(), Some(url.into()), filename.clone(),
            mime.clone(), content_length, headers,
        ).await.map_err(|e| format!("DB error: {e}"))?;

        if content_length > 0 {
            crate::runtime::sparse_file::create_sparse(
                &self.file_path(&id, &filename), content_length as u64,
            ).map_err(|e| format!("sparse file: {e}"))?;
        }

        info!(id, url, %mime, content_length, "file created");

        Ok(FileHandle {
            id, url: Some(url.into()), filename, mime,
            total_size: content_length as u64,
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
    pub async fn stream(&self) -> Result<FileStream, String> {
        self.stream_from(0).await
    }

    pub async fn stream_from(&self, offset: u64) -> Result<FileStream, String> {
        let path = self.store.file_path(&self.id, &self.filename);
        let file = tokio::fs::File::open(&path).await
            .map_err(|e| format!("open: {e}"))?;

        Ok(FileStream {
            file,
            cursor: offset,
            total_size: self.total_size,
            id: self.id.clone(),
            url: self.url.clone(),
            filename: self.filename.clone(),
            file_store: Arc::clone(&self.store),
            chunks: Arc::clone(&self.chunks),
            pending_watch: None,
        })
    }

    /// Ensure a chunk is downloaded (or being downloaded).
    /// Returns a watch receiver the caller can await.
    fn ensure_chunk(&self, chunk_idx: u64) -> watch::Receiver<ChunkState> {
        // Fast path: chunk already tracked
        if let Some(entry) = self.chunks.get(&chunk_idx) {
            return entry.value().clone();
        }

        // Check if already on disk (from a previous session)
        let start = chunk_idx * CHUNK_SIZE;
        let end = ((chunk_idx + 1) * CHUNK_SIZE).min(self.total_size);
        if end <= start {
            let (tx, rx) = watch::channel(ChunkState::Ready);
            self.chunks.insert(chunk_idx, rx.clone());
            drop(tx);
            return rx;
        }

        let (tx, rx) = watch::channel(ChunkState::Downloading);
        self.chunks.insert(chunk_idx, rx.clone());

        // Spawn download task
        let store = Arc::clone(&self.store);
        let id = self.id.clone();
        let url = self.url.clone();
        let filename = self.filename.clone();

        tokio::spawn(async move {
            let result = download_chunk(
                &store, &id, &filename, url.as_deref(), start as i64, end as i64,
            ).await;

            match result {
                Ok(()) => { let _ = tx.send(ChunkState::Ready); }
                Err(e) => { let _ = tx.send(ChunkState::Failed(e)); }
            }
        });

        rx
    }
}

async fn download_chunk(
    store: &FileStore,
    id: &str,
    filename: &str,
    url: Option<&str>,
    start: i64,
    end: i64,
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

    if accept_ranges {
        let range_header = format!("bytes={}-{}", start, end - 1);
        let bytes = store.client.get(url)
            .header(reqwest::header::RANGE, &range_header)
            .send().await
            .map_err(|e| format!("range fetch: {e}"))?
            .bytes().await
            .map_err(|e| format!("read body: {e}"))?;

        crate::runtime::sparse_file::write_at(&path, start as u64, &bytes)
            .map_err(|e| format!("write_at: {e}"))?;

        store.store.add_attachment_range(
            id.into(), start, start + bytes.len() as i64 - 1,
        ).await.map_err(|e| e.to_string())?;
    } else {
        // No range support — download everything
        let bytes = store.client.get(url)
            .send().await
            .map_err(|e| format!("download: {e}"))?
            .bytes().await
            .map_err(|e| format!("read body: {e}"))?;

        std::fs::write(&path, &bytes)
            .map_err(|e| format!("write: {e}"))?;

        let size = bytes.len() as i64;
        if size > 0 {
            store.store.add_attachment_range(id.into(), 0, size - 1)
                .await.map_err(|e| e.to_string())?;
        }
    }

    Ok(())
}

// ─── FileStream ──────────────────────────────────────────────────────────────

pub struct FileStream {
    file: tokio::fs::File,
    cursor: u64,
    total_size: u64,
    id: String,
    url: Option<String>,
    filename: String,
    file_store: Arc<FileStore>,
    chunks: ChunkMap,
    /// Watch receiver we're currently waiting on.
    pending_watch: Option<(u64, watch::Receiver<ChunkState>)>,
}

impl FileStream {
    fn chunk_index(&self) -> u64 {
        self.cursor / CHUNK_SIZE
    }

    fn ensure_chunk(&self, chunk_idx: u64) -> watch::Receiver<ChunkState> {
        // Reuse FileHandle's logic via the shared chunk map
        if let Some(entry) = self.chunks.get(&chunk_idx) {
            return entry.value().clone();
        }

        let start = chunk_idx * CHUNK_SIZE;
        let end = ((chunk_idx + 1) * CHUNK_SIZE).min(self.total_size);

        let (tx, rx) = watch::channel(ChunkState::Downloading);
        self.chunks.insert(chunk_idx, rx.clone());

        let store = Arc::clone(&self.file_store);
        let id = self.id.clone();
        let url = self.url.clone();
        let filename = self.filename.clone();

        tokio::spawn(async move {
            let result = download_chunk(
                &store, &id, &filename, url.as_deref(), start as i64, end as i64,
            ).await;
            match result {
                Ok(()) => { let _ = tx.send(ChunkState::Ready); }
                Err(e) => { let _ = tx.send(ChunkState::Failed(e)); }
            }
        });

        // Speculatively prefetch next chunk
        let next = chunk_idx + 1;
        if next * CHUNK_SIZE < self.total_size && !self.chunks.contains_key(&next) {
            let (tx2, rx2) = watch::channel(ChunkState::Downloading);
            self.chunks.insert(next, rx2);
            let store = Arc::clone(&self.file_store);
            let id = self.id.clone();
            let url = self.url.clone();
            let filename = self.filename.clone();
            let next_start = next * CHUNK_SIZE;
            let next_end = ((next + 1) * CHUNK_SIZE).min(self.total_size);
            tokio::spawn(async move {
                let result = download_chunk(
                    &store, &id, &filename, url.as_deref(),
                    next_start as i64, next_end as i64,
                ).await;
                match result {
                    Ok(()) => { let _ = tx2.send(ChunkState::Ready); }
                    Err(e) => { let _ = tx2.send(ChunkState::Failed(e)); }
                }
            });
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
        if self.cursor >= self.total_size {
            return Poll::Ready(Ok(()));
        }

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
                let cursor = self.cursor;
                let mut file = Pin::new(&mut self.file);

                if let Err(e) = file.as_mut().start_seek(std::io::SeekFrom::Start(cursor)) {
                    return Poll::Ready(Err(e));
                }
                match file.as_mut().poll_complete(cx) {
                    Poll::Ready(Ok(_)) => {}
                    Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                    Poll::Pending => return Poll::Pending,
                }

                let before = buf.filled().len();
                match file.poll_read(cx, buf) {
                    Poll::Ready(Ok(())) => {
                        let read = buf.filled().len() - before;
                        self.cursor += read as u64;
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
                self.cursor = (self.total_size as i64 + offset).max(0) as u64;
            }
            std::io::SeekFrom::Current(offset) => {
                self.cursor = (self.cursor as i64 + offset).max(0) as u64;
            }
        }
        self.pending_watch = None;
        Ok(())
    }

    fn poll_complete(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<std::io::Result<u64>> {
        Poll::Ready(Ok(self.cursor))
    }
}

// ─── Helpers ─────────────────────────────────────────────────────────────────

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

//! Sparse file I/O for partial downloads.
//!
//! Creates a file at its full declared size (sparse — no disk used for
//! unwritten regions) and supports writing/reading at arbitrary offsets.
//! The OS filesystem handles the holes natively.

use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

/// Create a sparse file at the given path with the declared total size.
/// The file is created but no disk space is allocated for the content —
/// reads from unwritten regions return zeros.
pub fn create_sparse(path: &Path, total_size: u64) -> std::io::Result<()> {
    let file = std::fs::File::create(path)?;
    file.set_len(total_size)?;
    Ok(())
}

/// Write bytes at a specific offset in an existing file.
pub fn write_at(path: &Path, offset: u64, data: &[u8]) -> std::io::Result<()> {
    let mut file = std::fs::OpenOptions::new().write(true).open(path)?;
    file.seek(SeekFrom::Start(offset))?;
    file.write_all(data)?;
    Ok(())
}

/// Read a range of bytes from a file.
pub fn read_range(path: &Path, offset: u64, len: usize) -> std::io::Result<Vec<u8>> {
    let mut file = std::fs::File::open(path)?;
    file.seek(SeekFrom::Start(offset))?;
    let mut buf = vec![0u8; len];
    file.read_exact(&mut buf)?;
    Ok(buf)
}

/// Open a file for streaming reads starting at an offset.
/// Returns the File handle positioned at the offset — the caller
/// drives the read loop.
pub fn open_at(path: &Path, offset: u64) -> std::io::Result<std::fs::File> {
    let mut file = std::fs::File::open(path)?;
    file.seek(SeekFrom::Start(offset))?;
    Ok(file)
}

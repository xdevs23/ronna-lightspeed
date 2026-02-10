use std::path::Path;

pub fn write_topic(
    context_dir: &Path,
    topic: &str,
    content: &str,
    append: bool,
) -> Result<(), ContextWriteError> {
    std::fs::create_dir_all(context_dir).map_err(ContextWriteError::Io)?;
    let file_path = context_dir.join(format!("{topic}.md"));

    if append && file_path.exists() {
        let existing = std::fs::read_to_string(&file_path).map_err(ContextWriteError::Io)?;
        let combined = if existing.ends_with('\n') {
            format!("{existing}{content}")
        } else {
            format!("{existing}\n{content}")
        };
        std::fs::write(&file_path, combined).map_err(ContextWriteError::Io)?;
    } else {
        std::fs::write(&file_path, content).map_err(ContextWriteError::Io)?;
    }

    Ok(())
}

#[derive(Debug, thiserror::Error)]
pub enum ContextWriteError {
    #[error("io error: {0}")]
    Io(std::io::Error),
}

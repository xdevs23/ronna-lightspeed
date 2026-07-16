use std::path::Path;

pub fn read_topic(context_dir: &Path, topic: &str) -> Result<String, ContextReadError> {
    let file_path = context_dir.join(format!("{topic}.md"));
    if !file_path.exists() {
        return Err(ContextReadError::TopicNotFound(topic.to_string()));
    }
    std::fs::read_to_string(&file_path).map_err(ContextReadError::Io)
}

pub fn list_topics(context_dir: &Path) -> Result<Vec<String>, ContextReadError> {
    if !context_dir.exists() {
        return Ok(Vec::new());
    }

    let mut topics = Vec::new();
    for entry in std::fs::read_dir(context_dir).map_err(ContextReadError::Io)? {
        let entry = entry.map_err(ContextReadError::Io)?;
        let path = entry.path();
        if path.extension().is_some_and(|ext| ext == "md")
            && let Some(stem) = path.file_stem()
        {
            topics.push(stem.to_string_lossy().to_string());
        }
    }
    topics.sort();
    Ok(topics)
}

#[derive(Debug, thiserror::Error)]
pub enum ContextReadError {
    #[error("topic not found: {0}")]
    TopicNotFound(String),

    #[error("io error: {0}")]
    Io(std::io::Error),
}

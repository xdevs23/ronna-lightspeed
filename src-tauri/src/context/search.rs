use std::path::Path;

use super::reader;

#[derive(Debug, Clone)]
pub struct SearchMatch {
    pub topic: String,
    pub line_number: usize,
    pub line: String,
}

pub fn search(context_dir: &Path, query: &str) -> Result<Vec<SearchMatch>, SearchError> {
    let topics = reader::list_topics(context_dir).map_err(SearchError::Read)?;
    let query_lower = query.to_lowercase();
    let mut matches = Vec::new();

    for topic in topics {
        let content = reader::read_topic(context_dir, &topic).map_err(SearchError::Read)?;
        for (i, line) in content.lines().enumerate() {
            if line.to_lowercase().contains(&query_lower) {
                matches.push(SearchMatch {
                    topic: topic.clone(),
                    line_number: i + 1,
                    line: line.to_string(),
                });
            }
        }
    }

    Ok(matches)
}

#[derive(Debug, thiserror::Error)]
pub enum SearchError {
    #[error("read error: {0}")]
    Read(#[from] reader::ContextReadError),
}

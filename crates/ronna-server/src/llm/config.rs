use serde_json::json;

use super::types::ToolDefinition;

pub fn tool_definitions() -> Vec<ToolDefinition> {
    vec![
        ToolDefinition {
            name: "read_file".to_string(),
            description: "Read the contents of a file at a given path.".to_string(),
            parameters: json!({
                "type": "object",
                "required": ["path"],
                "properties": {
                    "path": { "type": "string", "description": "File path relative to the worktree root" },
                    "offset": { "type": "integer", "minimum": 0, "description": "Line offset to start reading from" },
                    "limit": { "type": "integer", "minimum": 1, "description": "Maximum number of lines to read" }
                }
            }),
        },
        ToolDefinition {
            name: "write_file".to_string(),
            description: "Write content to a file, creating it if it doesn't exist.".to_string(),
            parameters: json!({
                "type": "object",
                "required": ["path", "content"],
                "properties": {
                    "path": { "type": "string", "description": "File path relative to the worktree root" },
                    "content": { "type": "string", "description": "Content to write to the file" }
                }
            }),
        },
        ToolDefinition {
            name: "list_files".to_string(),
            description: "List files in a directory.".to_string(),
            parameters: json!({
                "type": "object",
                "required": ["path"],
                "properties": {
                    "path": { "type": "string", "description": "Directory path relative to the worktree root" },
                    "recursive": { "type": "boolean", "description": "Whether to list recursively" }
                }
            }),
        },
        ToolDefinition {
            name: "search_files".to_string(),
            description: "Search for a pattern across files.".to_string(),
            parameters: json!({
                "type": "object",
                "required": ["pattern"],
                "properties": {
                    "pattern": { "type": "string", "description": "Regex pattern to search for" },
                    "path": { "type": "string", "description": "Directory to search in (defaults to worktree root)" },
                    "glob": { "type": "string", "description": "File glob pattern to filter files" }
                }
            }),
        },
        ToolDefinition {
            name: "execute_command".to_string(),
            description: "Execute a shell command in the sandboxed environment.".to_string(),
            parameters: json!({
                "type": "object",
                "required": ["command"],
                "properties": {
                    "command": { "type": "string", "description": "Shell command to execute" },
                    "working_dir": { "type": "string", "description": "Working directory (defaults to worktree root)" },
                    "timeout_secs": { "type": "integer", "minimum": 1, "description": "Timeout in seconds (default 30)" }
                }
            }),
        },
        ToolDefinition {
            name: "send_message".to_string(),
            description: "Send a message to a specific agent.".to_string(),
            parameters: json!({
                "type": "object",
                "required": ["to", "content"],
                "properties": {
                    "to": { "type": "string", "description": "Target agent ID" },
                    "content": { "type": "string", "description": "Message content" }
                }
            }),
        },
        ToolDefinition {
            name: "broadcast".to_string(),
            description: "Broadcast a message to all agents in the session.".to_string(),
            parameters: json!({
                "type": "object",
                "required": ["content"],
                "properties": {
                    "content": { "type": "string", "description": "Message content to broadcast" }
                }
            }),
        },
        ToolDefinition {
            name: "query_context".to_string(),
            description: "Query project context on a specific topic.".to_string(),
            parameters: json!({
                "type": "object",
                "required": ["topic"],
                "properties": {
                    "topic": { "type": "string", "description": "Context topic to query (e.g. 'architecture', 'code-style')" }
                }
            }),
        },
        ToolDefinition {
            name: "update_context".to_string(),
            description: "Update project context for a topic.".to_string(),
            parameters: json!({
                "type": "object",
                "required": ["topic", "content"],
                "properties": {
                    "topic": { "type": "string", "description": "Context topic to update" },
                    "content": { "type": "string", "description": "New content to write or append" },
                    "append": { "type": "boolean", "description": "Append to existing content instead of replacing" }
                }
            }),
        },
        ToolDefinition {
            name: "search_context".to_string(),
            description: "Search across all project context files.".to_string(),
            parameters: json!({
                "type": "object",
                "required": ["query"],
                "properties": {
                    "query": { "type": "string", "description": "Search query string" }
                }
            }),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_definitions_complete() {
        let tools = tool_definitions();
        assert_eq!(tools.len(), 10);

        let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
        assert!(names.contains(&"read_file"));
        assert!(names.contains(&"write_file"));
        assert!(names.contains(&"execute_command"));
        assert!(names.contains(&"send_message"));
        assert!(names.contains(&"broadcast"));
        assert!(names.contains(&"query_context"));
    }
}

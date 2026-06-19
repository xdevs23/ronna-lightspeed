use std::path::{Component, Path, PathBuf};

use crate::llm::types::ToolDefinition;
use crate::runtime;

use super::{ToolContext, ToolHandler, ToolOutcome};

/// Serves the hand-written harness manual to the model.
///
/// Synchronous: reads a markdown page from `<harness>/manual/` and returns it
/// directly. No CER, no Deno — there's nothing to schedule, just file IO.
pub struct ReadManualHandler;

#[async_trait::async_trait]
impl ToolHandler for ReadManualHandler {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "read_manual".into(),
            description: "Read the Ronna harness manual — terse, example-first docs for the \
                          `execute_code` TypeScript runtime and the `Ronna.*` API. \
                          Call with no arguments to get the table of contents, or pass `{ path }` \
                          (e.g. \"web.md\") to read a specific page. \
                          Read this when execute_code behaves unexpectedly (empty `{}` results, \
                          async iterables, fresh-scope surprises) or before guessing at the API."
                .into(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Manual page to read (e.g. \"web.md\"). Omit for the table of contents."
                    }
                }
            }),
        }
    }

    async fn execute(&self, input: &str, ctx: ToolContext<'_>) -> ToolOutcome {
        let manual_root = runtime::harness_path(ctx.app).join("manual");

        let path = serde_json::from_str::<serde_json::Value>(input)
            .ok()
            .and_then(|v| v["path"].as_str().map(str::trim).map(String::from))
            .filter(|p| !p.is_empty());

        match path {
            None => read_table_of_contents(&manual_root),
            Some(page) => read_page(&manual_root, &page),
        }
    }
}

/// Read `index.md` (the table of contents). If it's missing, fall back to
/// listing the pages actually present so the model still learns the surface.
fn read_table_of_contents(manual_root: &Path) -> ToolOutcome {
    let index = manual_root.join("index.md");
    match std::fs::read_to_string(&index) {
        Ok(contents) => ToolOutcome::Done(contents),
        Err(_) => ToolOutcome::Error(format!(
            "manual table of contents not found. Available pages: {}",
            list_pages(manual_root)
        )),
    }
}

/// Resolve and read a requested page, enforcing the manual sandbox.
fn read_page(manual_root: &Path, requested: &str) -> ToolOutcome {
    let resolved = match resolve_within_manual(manual_root, requested) {
        Ok(p) => p,
        Err(reason) => return ToolOutcome::Error(reason),
    };

    match std::fs::read_to_string(&resolved) {
        Ok(contents) => ToolOutcome::Done(contents),
        Err(_) => ToolOutcome::Error(format!(
            "no such manual page: '{requested}'. Available pages: {}",
            list_pages(manual_root)
        )),
    }
}

/// List the `.md` files in the manual directory, comma-separated.
/// Used to degrade gracefully to a table of contents on a miss.
fn list_pages(manual_root: &Path) -> String {
    let mut pages: Vec<String> = std::fs::read_dir(manual_root)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            name.ends_with(".md").then_some(name)
        })
        .collect();
    pages.sort();
    if pages.is_empty() {
        "(none)".to_string()
    } else {
        pages.join(", ")
    }
}

/// Resolve a requested page path against the manual root, rejecting anything
/// that could escape the sandbox.
///
/// Defense in depth: first a lexical check (no absolute paths, no `..`, only
/// plain `.md` files), then a canonical containment check that also defeats
/// symlinks pointing outside the manual dir.
fn resolve_within_manual(manual_root: &Path, requested: &str) -> Result<PathBuf, String> {
    let rejected = || format!("invalid manual path: '{requested}'. Pass a plain page name like \"web.md\".");

    let candidate = Path::new(requested);

    if candidate.is_absolute() {
        return Err(rejected());
    }
    if candidate.extension().and_then(|e| e.to_str()) != Some("md") {
        return Err(rejected());
    }
    // Only normal path components are allowed — no `..`, no `.`, no root/prefix.
    if !candidate
        .components()
        .all(|c| matches!(c, Component::Normal(_)))
    {
        return Err(rejected());
    }

    let joined = manual_root.join(candidate);

    // Canonicalize both sides and verify containment. Canonicalization requires
    // the file to exist; a non-existent (but lexically valid) page falls through
    // to the IO error in `read_page`, which degrades to the page listing.
    let canonical_root = match manual_root.canonicalize() {
        Ok(r) => r,
        Err(_) => return Ok(joined),
    };
    match joined.canonicalize() {
        Ok(canonical_file) if canonical_file.starts_with(&canonical_root) => Ok(canonical_file),
        Ok(_) => Err(rejected()),
        Err(_) => Ok(joined),
    }
}

#[cfg(test)]
mod tests {
    use super::{ToolOutcome, read_table_of_contents, resolve_within_manual};
    use std::fs;

    use std::sync::atomic::{AtomicU32, Ordering};

    static COUNTER: AtomicU32 = AtomicU32::new(0);

    /// A fresh, isolated manual dir per test so parallel tests don't collide.
    fn temp_manual() -> std::path::PathBuf {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "ronna-manual-test-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let manual = dir.join("manual");
        fs::create_dir_all(&manual).unwrap();
        fs::write(manual.join("index.md"), "# TOC").unwrap();
        fs::write(manual.join("web.md"), "# Web").unwrap();
        manual
    }

    #[test]
    fn accepts_valid_page() {
        let manual = temp_manual();
        let resolved = resolve_within_manual(&manual, "web.md").unwrap();
        assert!(resolved.ends_with("web.md"));
        assert!(resolved.starts_with(manual.canonicalize().unwrap()));
    }

    #[test]
    fn rejects_parent_traversal() {
        let manual = temp_manual();
        assert!(resolve_within_manual(&manual, "../secret.md").is_err());
        assert!(resolve_within_manual(&manual, "../../etc/passwd.md").is_err());
        assert!(resolve_within_manual(&manual, "sub/../../escape.md").is_err());
    }

    #[test]
    fn rejects_absolute_path() {
        let manual = temp_manual();
        assert!(resolve_within_manual(&manual, "/etc/passwd.md").is_err());
        assert!(resolve_within_manual(&manual, "/etc/passwd").is_err());
    }

    #[test]
    fn rejects_non_markdown() {
        let manual = temp_manual();
        assert!(resolve_within_manual(&manual, "web.txt").is_err());
        assert!(resolve_within_manual(&manual, "web").is_err());
        assert!(resolve_within_manual(&manual, "secrets.json").is_err());
    }

    #[test]
    #[cfg(unix)]
    fn rejects_symlink_escape() {
        use std::os::unix::fs::symlink;
        let manual = temp_manual();
        let outside = manual.parent().unwrap().join("outside.md");
        fs::write(&outside, "# Outside").unwrap();
        let link = manual.join("escape.md");
        let _ = fs::remove_file(&link);
        symlink(&outside, &link).unwrap();

        // Lexically valid (plain .md, normal components) but canonicalizes
        // outside the manual root — must be rejected.
        assert!(resolve_within_manual(&manual, "escape.md").is_err());
    }

    #[test]
    fn no_arg_returns_table_of_contents() {
        let manual = temp_manual();
        match read_table_of_contents(&manual) {
            ToolOutcome::Done(contents) => assert_eq!(contents, "# TOC"),
            _ => panic!("expected the table of contents"),
        }
    }

    #[test]
    fn missing_index_lists_available_pages() {
        let manual = temp_manual();
        fs::remove_file(manual.join("index.md")).unwrap();
        match read_table_of_contents(&manual) {
            ToolOutcome::Error(msg) => assert!(msg.contains("web.md")),
            _ => panic!("expected an error listing pages"),
        }
    }

    #[test]
    fn accepts_nonexistent_in_bounds_page() {
        // A lexically valid but missing page is allowed through here;
        // read_page surfaces the IO error and lists valid pages.
        let manual = temp_manual();
        let resolved = resolve_within_manual(&manual, "store.md").unwrap();
        assert!(resolved.ends_with("store.md"));
    }
}

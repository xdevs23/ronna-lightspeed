use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_lsp::lsp_types::{
    self, request::Request, ClientCapabilities, InitializeParams, InitializedParams, SymbolKind,
    TextDocumentClientCapabilities, Url, WorkspaceClientCapabilities, WorkspaceFolder,
};
use async_lsp::LanguageServer;
use once_cell::sync::Lazy;
use serde_json::Value;
use tokio::process::Command;
use tokio::sync::Mutex;
use tracing::info;

pub static LSP_REGISTRY: Lazy<Vec<LspSpec>> = Lazy::new(|| {
    vec![LspSpec {
        cmd: vec!["deno".into(), "lsp".into()],
        filetypes: vec![
            "ts".into(),
            "tsx".into(),
            "js".into(),
            "jsx".into(),
            "mts".into(),
            "mjs".into(),
        ],
        root_markers: vec!["deno.json".into(), "deno.jsonc".into(), "deno.lock".into()],
        settings: serde_json::json!({
            "deno": {
                "enable": true,
                "suggest": {
                    "imports": {
                        "hosts": {
                            "https://deno.land": true
                        }
                    }
                }
            }
        }),
    }]
});

#[derive(Debug, Clone)]
pub struct LspSpec {
    pub cmd: Vec<String>,
    pub filetypes: Vec<String>,
    pub root_markers: Vec<String>,
    pub settings: Value,
}

#[derive(Debug, thiserror::Error)]
pub enum LspError {
    #[error("spawn failed: {0}")]
    Spawn(String),
    #[error("io error: {0}")]
    Io(String),
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error("LSP error: {0}")]
    Server(String),
    #[error("timeout")]
    Timeout,
    #[error("process crashed")]
    Crashed,
    #[error("no LSP for file type")]
    NoLsp,
}

// --- Adapter: owns a single LSP server process ---

struct LspProcess {
    server: async_lsp::ServerSocket,
    _child: tokio::process::Child,
    _mainloop: tokio::task::JoinHandle<()>,
}

pub struct LspAdapter {
    spec: LspSpec,
    process: Option<Arc<Mutex<LspProcess>>>,
    server_id: Option<String>,
    workspace: PathBuf,
}

impl LspAdapter {
    fn new(spec: LspSpec, workspace: PathBuf) -> Self {
        Self {
            spec,
            process: None,
            server_id: None,
            workspace,
        }
    }

    pub async fn request<R>(&mut self, params: R::Params) -> Result<R::Result, LspError>
    where
        R: Request,
    {
        let process = self.ensure_running().await?;
        let guard = process.lock().await;
        guard
            .server
            .request::<R>(params)
            .await
            .map_err(|e| LspError::Server(e.to_string()))
    }

    pub async fn notify<N>(&mut self, params: N::Params) -> Result<(), LspError>
    where
        N: async_lsp::lsp_types::notification::Notification,
    {
        let process = self.ensure_running().await?;
        let guard = process.lock().await;
        guard
            .server
            .notify::<N>(params)
            .map_err(|e| LspError::Server(e.to_string()))
    }

    pub fn server_id(&self) -> Option<&str> {
        self.server_id.as_deref()
    }

    async fn ensure_running(&mut self) -> Result<Arc<Mutex<LspProcess>>, LspError> {
        if let Some(ref process) = self.process {
            return Ok(process.clone());
        }
        self.spawn_and_initialize().await
    }

    async fn spawn_and_initialize(&mut self) -> Result<Arc<Mutex<LspProcess>>, LspError> {
        let program = self
            .spec
            .cmd
            .first()
            .ok_or_else(|| LspError::Spawn("empty command".into()))?;
        let args: Vec<_> = self.spec.cmd.iter().skip(1).map(String::as_str).collect();

        info!(cmd = ?self.spec.cmd, workspace = %self.workspace.display(), "spawning LSP server");

        let mut child = Command::new(program)
            .args(&args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .env("NO_COLOR", "1")
            .spawn()
            .map_err(|e| LspError::Spawn(format!("failed to spawn {:?}: {e}", self.spec.cmd)))?;

        info!(pid = child.id(), "LSP process spawned");

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| LspError::Spawn("no stdin".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| LspError::Spawn("no stdout".into()))?;

        if let Some(stderr) = child.stderr.take() {
            use tokio::io::{AsyncBufReadExt, BufReader};
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if !line.trim().is_empty() {
                        tracing::warn!(line, "lsp stderr");
                    }
                }
            });
        }

        let settings = self.spec.settings.clone();
        let (mainloop, server) = async_lsp::MainLoop::new_client(|_| {
            let mut router = async_lsp::router::Router::new(());
            router.request::<lsp_types::request::WorkspaceConfiguration, _>(
                move |_, params| {
                    let settings = settings.clone();
                    async move {
                        Ok(params
                            .items
                            .iter()
                            .map(|item| {
                                item.section
                                    .as_deref()
                                    .and_then(|s| settings.get(s).cloned())
                                    .unwrap_or(Value::Null)
                            })
                            .collect())
                    }
                },
            );
            router.request::<lsp_types::request::RegisterCapability, _>(|_, _| async { Ok(()) });
            router.unhandled_notification(|_, _| std::ops::ControlFlow::Continue(()));
            router
        });

        let mainloop_handle = tokio::spawn(async move {
            use tokio_util::compat::{TokioAsyncReadCompatExt, TokioAsyncWriteCompatExt};
            match mainloop
                .run_buffered(stdout.compat(), stdin.compat_write())
                .await
            {
                Ok(()) => info!("LSP mainloop exited cleanly"),
                Err(e) => tracing::error!(error = %e, "LSP mainloop exited with error"),
            }
        });

        let process = Arc::new(Mutex::new(LspProcess {
            server,
            _child: child,
            _mainloop: mainloop_handle,
        }));

        let root_uri = Url::from_file_path(&self.workspace)
            .map_err(|_| LspError::Protocol("invalid workspace path".into()))?;

        info!("sending LSP initialize request");
        let init_result = {
            let mut guard = process.lock().await;
            #[allow(deprecated)] // root_uri set alongside workspace_folders for older LSP servers
            guard
                .server
                .initialize(InitializeParams {
                    root_uri: Some(root_uri.clone()),
                    workspace_folders: Some(vec![WorkspaceFolder {
                        uri: root_uri,
                        name: "workspace".into(),
                    }]),
                    capabilities: ClientCapabilities {
                        text_document: Some(TextDocumentClientCapabilities {
                            hover: Some(lsp_types::HoverClientCapabilities {
                                dynamic_registration: Some(true),
                                content_format: Some(vec![
                                    lsp_types::MarkupKind::Markdown,
                                    lsp_types::MarkupKind::PlainText,
                                ]),
                            }),
                            ..Default::default()
                        }),
                        workspace: Some(WorkspaceClientCapabilities {
                            configuration: Some(true),
                            did_change_configuration: Some(
                                lsp_types::DynamicRegistrationClientCapabilities {
                                    dynamic_registration: Some(true),
                                },
                            ),
                            ..Default::default()
                        }),
                        ..Default::default()
                    },
                    initialization_options: Some(self.spec.settings.clone()),
                    ..InitializeParams::default()
                })
                .await
                .map_err(|e| LspError::Server(e.to_string()))?
        };

        if let Some(server_info) = init_result.server_info {
            info!(name = %server_info.name, "LSP server initialized");
            self.server_id = Some(server_info.name);
        }

        {
            let mut guard = process.lock().await;
            guard
                .server
                .initialized(InitializedParams {})
                .map_err(|e| LspError::Server(e.to_string()))?;
        }

        self.process = Some(process.clone());
        Ok(process)
    }
}

// --- Manager: routes to the right adapter by file type ---

pub struct LspManager {
    workspace: PathBuf,
    adapters: HashMap<String, LspAdapter>,
}

impl LspManager {
    pub fn new(workspace: PathBuf) -> Self {
        Self {
            workspace,
            adapters: HashMap::new(),
        }
    }

    pub fn adapter_for_file(&mut self, file: &Path) -> Result<&mut LspAdapter, LspError> {
        let spec = self.find_spec_for_file(file).ok_or(LspError::NoLsp)?;
        self.ensure_adapter(spec)
    }

    pub fn adapter_for_filetype(&mut self, ext: &str) -> Result<&mut LspAdapter, LspError> {
        let spec = self.find_spec_for_ext(ext).ok_or(LspError::NoLsp)?;
        self.ensure_adapter(spec)
    }

    fn ensure_adapter(&mut self, spec: LspSpec) -> Result<&mut LspAdapter, LspError> {
        let key = spec.cmd.join(" ");
        if !self.adapters.contains_key(&key) {
            self.adapters
                .insert(key.clone(), LspAdapter::new(spec, self.workspace.clone()));
        }
        Ok(self.adapters.get_mut(&key).unwrap())
    }

    fn find_spec_for_file(&self, file: &Path) -> Option<LspSpec> {
        let ext = file.extension()?.to_str()?;
        LSP_REGISTRY
            .iter()
            .filter(|spec| spec.filetypes.iter().any(|ft| ft == ext))
            .find(|spec| self.has_root_marker_from(file, &spec.root_markers))
            .cloned()
    }

    fn find_spec_for_ext(&self, ext: &str) -> Option<LspSpec> {
        LSP_REGISTRY
            .iter()
            .filter(|spec| spec.filetypes.iter().any(|ft| ft == ext))
            .find(|spec| self.has_root_marker_at_workspace(&spec.root_markers))
            .cloned()
    }

    fn has_root_marker_at_workspace(&self, markers: &[String]) -> bool {
        markers.iter().any(|m| self.workspace.join(m).exists())
    }

    fn has_root_marker_from(&self, file: &Path, markers: &[String]) -> bool {
        let mut current = file as &Path;
        loop {
            let parent = match current.parent() {
                Some(p) => p,
                None => return false,
            };
            if markers.iter().any(|m| parent.join(m).exists()) {
                return true;
            }
            if parent == self.workspace {
                return false;
            }
            current = parent;
        }
    }
}

// --- Helpers ---

pub fn uri_to_path(uri: &Url) -> String {
    uri.to_file_path()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| uri.to_string())
}

pub fn symbol_kind_name(kind: SymbolKind) -> &'static str {
    match kind {
        SymbolKind::FILE => "file",
        SymbolKind::MODULE => "module",
        SymbolKind::NAMESPACE => "namespace",
        SymbolKind::PACKAGE => "package",
        SymbolKind::CLASS => "class",
        SymbolKind::METHOD => "method",
        SymbolKind::PROPERTY => "property",
        SymbolKind::FIELD => "field",
        SymbolKind::CONSTRUCTOR => "constructor",
        SymbolKind::ENUM => "enum",
        SymbolKind::INTERFACE => "interface",
        SymbolKind::FUNCTION => "function",
        SymbolKind::VARIABLE => "variable",
        SymbolKind::CONSTANT => "constant",
        SymbolKind::STRING => "string",
        SymbolKind::NUMBER => "number",
        SymbolKind::BOOLEAN => "boolean",
        SymbolKind::ARRAY => "array",
        SymbolKind::STRUCT => "struct",
        SymbolKind::EVENT => "event",
        SymbolKind::OPERATOR => "operator",
        SymbolKind::TYPE_PARAMETER => "type_parameter",
        _ => "unknown",
    }
}

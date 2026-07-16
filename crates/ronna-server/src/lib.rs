//! Ronna server core — everything that owns state and behavior: the block
//! ledger, the agency ratchet, providers, worktrees, the sandbox, SQLite, the
//! push bus. This crate has ZERO dependency on Tauri (docs/client-server.md §3):
//! the desktop shell and, in Phase B, the axum HTTP/WS layer are thin adapters
//! that drive this core through [`AppContext`] and the push hub on [`turns::EventBus`].
//!
//! The service-locator that used to be `tauri::AppHandle` is now the plain,
//! Tauri-free [`AppContext`]: a cloneable bundle of the core's shared handles
//! (store, bus, provider registry, tool registry, search, file store, harness
//! locator). Every spawned core task takes an `AppContext` instead of an
//! `AppHandle`, and `tokio::spawn` replaces `tauri::async_runtime::spawn`.

pub mod actions;
pub mod agency;
pub mod agent;
pub mod api;
pub mod app_context;
pub mod bootstrap;
pub mod chat;
pub mod context;
pub mod deferred;
pub mod file_store;
pub mod http;
pub mod ingestion;
pub mod lattice;
pub mod llm;
pub mod metadata;
pub mod platform;
pub mod project;
pub mod reactivity;
pub mod runtime;
pub mod sandbox;
pub mod search;
pub mod server;
pub mod session;
pub mod skills;
pub mod store;
pub mod tools;
pub mod turns;
pub mod worktree;

pub use app_context::{AppContext, HarnessLocator};

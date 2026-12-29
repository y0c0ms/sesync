//! sesync daemon, Rust port. See daemon/sesync.py for the Python original.
//!
//! Module groups; [AGENTS.md](../AGENTS.md) carries the rules and invariants, and
//! [docs/ARCHITECTURE.md](../docs/ARCHITECTURE.md) the design and wire formats.

// Shared persistent state (local sources and team floors/push records).
pub mod state;

// The user's home directory, the root of every default path.
pub mod home;

// The `ureq` agents every HTTPS call uses, on the operating system's certificate store.
pub mod http_agent;

// The harnesses, one module each behind one interface; everything else asks the registry.
pub mod harness;

// Local pipeline: change detection, mirrors and locks.
pub mod archive;
pub mod archive_store;
pub mod divergence;
pub mod lock;
pub mod mirror;
pub mod mirror_cleanup;
pub mod mirror_write;
pub mod pass;
pub mod prompts;
pub mod scan;
pub mod turn;

// Manage TUI: state, key handling, rendering, dialogs.
pub mod app;
pub mod chat;
pub mod cli_help;
pub mod clipboard;
pub mod form;
pub mod herdr_check;
pub mod herdr_open;
pub mod keys;
pub mod manage;
pub mod palette;
pub mod proc_tree;
pub mod qr;
pub mod remote;
pub mod remote_http;
pub mod session_cols;
pub mod theme;
pub mod title_worker;
pub mod tui;
pub mod ui;

// Team client: admin CLI, join, sealing, push/pull, daemon pass.
// team_conflict and team_pull are test-only today (see AGENTS.md).
pub mod device_keys;
pub mod members;
pub mod sealed;
pub mod team_actions;
pub mod team_backoff;
pub mod team_cli;
pub mod team_compare;
pub mod team_conflict;
pub mod team_import;
pub mod team_join;
pub mod team_url;
pub mod team_pass;
pub mod team_pull;
pub mod team_pull_verified;
pub mod team_reseal;
pub mod team_push;
pub mod team_sync;
pub mod team_watch;
pub mod turns;

// Phone bridge: `sesync bridge`, the WebSocket server the Orca app pairs with. Only that subcommand runs it.
pub mod bridge;
// Other machines' bridges, as their client: `sesync machine`. Only that subcommand runs it.
pub mod machines;
/// `sesync view`: the sessions of all paired computers in one terminal window.
pub mod view;

// Test-only: the shared staging helper for fake CLIs (the same file the integration tests include).
#[cfg(all(test, unix))]
#[path = "../tests/support/fake_cli.rs"]
pub(crate) mod fake_cli;

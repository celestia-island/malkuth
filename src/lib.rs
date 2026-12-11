//! # malkuth
//!
//! Service-supervision toolkit for long-running Rust programs: JSON-RPC over
//! pluggable transports (TCP / WebSocket / IPC), supervised workers, split
//! health probes, coordination locks and lease-based leader election.
//!
//! ## Feature flags
//!
//! | Feature | What it enables |
//! | --- | --- |
//! | `tcp` *(default)* | TCP JSON-RPC transport |
//! | `ws` | WebSocket transport |
//! | `ipc` | Unix-domain-socket / named-pipe transport |
//! | `signals` *(default)* | OS-signal exit source (SIGINT/TERM/HUP/QUIT) |
//! | `worker` | OTP-style child-process supervision |
//! | `probes` | axum `/healthz` + `/readyz` routes |
//! | `file-lock` | POSIX `flock` coordination-lock backend (Unix only) |
//! | `lease` | File-lease lock with TTL auto-expiry |
//! | `pg-lock` | PostgreSQL advisory-lock backend |
//! | `replica` | In-memory instance registry |
//! | `leader-follower` | Lease-based leader elector |
//! | `cli` | `malkuth` watchdog binary (pod pool + sticky proxy) |

// ── Layer 1: lifecycle & wire types ────────────────────────────
pub mod deployment;
pub mod drain_auth;
pub mod gate_grant;
pub mod gate_receipt;
pub mod hooks;
pub mod lifecycle;
pub mod traits;
pub mod types;
pub mod wire;

// ── Layer 2: coordination backends ─────────────────────────────
#[cfg(feature = "lease")]
pub mod lease;
#[cfg(all(unix, feature = "file-lock"))]
pub mod lock;

// ── Layer 3: JSON-RPC + transports ─────────────────────────────
pub mod client;
pub mod codec;
pub mod jsonrpc;
pub mod server;
pub mod service;

#[cfg(any(feature = "tcp", feature = "ws", feature = "ipc"))]
pub mod transport;

// ── Layer 4: runtime facilities ────────────────────────────────
#[cfg(feature = "leader-follower")]
pub mod leader;
#[cfg(feature = "pg-lock")]
pub mod pg_lock;
#[cfg(feature = "probes")]
pub mod probes;
pub mod provenance;
#[cfg(feature = "replica")]
pub mod registry;
#[cfg(feature = "signals")]
pub mod signals;
#[cfg(feature = "worker")]
pub mod worker;

// ── Optional MCP server ───────────────────────────────────────
#[cfg(feature = "mcp")]
pub mod mcp;

// ── Info page (CLI only) ────────────────────────────────────
#[cfg(feature = "cli")]
pub mod info_page;

// ── TOML configuration (cli + worker features) ──────────────────
#[cfg(all(feature = "cli", feature = "worker"))]
pub mod config;

// ── Convenience re-exports ─────────────────────────────────────
pub use hooks::{DrainHook, ExitReason, ExitSource, Heartbeat, HeartbeatReport, ProbeSink};
pub use jsonrpc::{Id, Request, Response, Router, RpcError, RpcHandler};
pub use lifecycle::{DrainController, ShutdownKind};
pub use traits::{CoordinationLock, InstanceRegistry, LeaderElector, LockError, LockGuard};
pub use types::*;
pub use wire::{Transport, WireConn, WireListener};

pub use client::{Client, ClientPool};
pub use server::Server;
pub use service::Supervised;

#[cfg(feature = "worker")]
pub use worker::{Supervisor, WorkerSpec};

#[cfg(feature = "probes")]
pub use probes::{ProbeState, probe_router};

// ── TLS crypto provider ────────────────────────────────────────
/// Install the process-wide rustls crypto provider.
///
/// `reqwest` is built with `rustls-no-provider` so the binary never pulls
/// `aws-lc-sys` (banned by `deny.toml`, and a cross-compilation burden for
/// static musl). Every TLS client therefore shares the pure-Rust `ring`
/// provider, installed once before the first `reqwest::Client` is built.
#[cfg(any(feature = "cli", feature = "mcp"))]
pub fn install_crypto_provider() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        #[allow(deprecated)] // rustls 0.23.48: ring is the shared provider by design here
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

/// [`reqwest::ClientBuilder`] with the process-wide ring provider installed.
#[cfg(any(feature = "cli", feature = "mcp"))]
pub fn http_client_builder() -> reqwest::ClientBuilder {
    install_crypto_provider();
    reqwest::Client::builder()
}

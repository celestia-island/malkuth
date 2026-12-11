//! Split health probes: `/healthz` (liveness) + `/readyz` (readiness, with a
//! drain bit), exposed over axum. The same state also implements
//! [`ProbeSink`], so the readiness/liveness can be served identically over
//! JSON-RPC (`Lifecycle.Status` / `Lifecycle.Health`) with no HTTP framework.

use std::{sync::Arc, time::Instant};

use async_trait::async_trait;
use axum::{
    Router,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Json, Response},
    routing::get,
};

use crate::{DependencyCheck, DrainState, HealthStatus, ProbeSink, ReadyStatus};

type DepChecker = std::sync::Arc<dyn Fn() -> bool + Send + Sync>;

/// Shared state for the probe routes + the [`ProbeSink`] impl. Clone it cheaply.
#[derive(Clone)]
pub struct ProbeState {
    inner: Arc<ProbeInner>,
}

struct ProbeInner {
    version: String,
    start: Instant,
    drain_state: std::sync::Mutex<DrainState>,
    generation: std::sync::Mutex<Option<u64>>,
    deps: std::sync::Mutex<Vec<(String, DepChecker)>>,
}

impl ProbeState {
    #[must_use]
    pub fn new(version: impl Into<String>) -> Self {
        Self {
            inner: Arc::new(ProbeInner {
                version: version.into(),
                start: Instant::now(),
                drain_state: std::sync::Mutex::new(DrainState::Active),
                generation: std::sync::Mutex::new(None),
                deps: std::sync::Mutex::new(Vec::new()),
            }),
        }
    }

    /// Register a readiness dependency.
    pub fn add_dependency<F>(&self, name: impl Into<String>, check: F)
    where
        F: Fn() -> bool + Send + Sync + 'static,
    {
        self.inner
            .deps
            .lock()
            .unwrap()
            .push((name.into(), Arc::new(check)));
    }

    /// Set the drain state (Active / Draining / Reloading).
    pub fn set_drain_state(&self, state: DrainState) {
        *self.inner.drain_state.lock().unwrap() = state;
    }

    /// Record the deployment generation.
    pub fn set_generation(&self, generation: Option<u64>) {
        *self.inner.generation.lock().unwrap() = generation;
    }
}

#[async_trait]
impl ProbeSink for ProbeState {
    async fn ready(&self) -> ReadyStatus {
        let drain_state = self
            .inner
            .drain_state
            .lock()
            .ok()
            .map_or(DrainState::Draining, |g| *g);
        let generation = self.inner.generation.lock().ok().and_then(|g| *g);
        let draining = matches!(drain_state, DrainState::Draining | DrainState::Reloading);
        if let Ok(deps) = self.inner.deps.lock() {
            let mut dependencies = Vec::with_capacity(deps.len());
            let mut all_ok = true;
            for (name, check) in deps.iter() {
                let ok = check();
                if !ok {
                    all_ok = false;
                }
                dependencies.push(DependencyCheck {
                    name: name.clone(),
                    ok,
                    detail: if ok { None } else { Some("unhealthy".into()) },
                });
            }
            let ready = !draining && all_ok;
            ReadyStatus {
                ready,
                draining,
                dependencies,
                generation,
            }
        } else {
            ReadyStatus {
                ready: false,
                draining: true,
                dependencies: vec![DependencyCheck {
                    name: "internal_lock".into(),
                    ok: false,
                    detail: Some("registry mutex poisoned".into()),
                }],
                generation: None,
            }
        }
    }

    async fn health(&self) -> HealthStatus {
        HealthStatus {
            alive: true,
            pid: std::process::id(),
            uptime_secs: self.inner.start.elapsed().as_secs(),
            version: self.inner.version.clone(),
        }
    }
}

/// Build a `Router<()>` exposing `GET /healthz` and `GET /readyz`.
pub fn probe_router(state: ProbeState) -> Router<()> {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz))
        .with_state(state)
}

async fn healthz(State(state): State<ProbeState>) -> Json<HealthStatus> {
    Json(state.health().await)
}

async fn readyz(State(state): State<ProbeState>) -> Response {
    let status = state.ready().await;
    let code = if status.ready {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (code, Json(status)).into_response()
}

/// Build a `Router<()>` exposing `GET /provenance` with this process's
/// build provenance. **Loopback only**: the caller must bind it to
/// `127.0.0.1`, never to the address `/healthz` is served on. Which commit
/// is running is operational detail, and a binary that announces it on a
/// public interface tells an attacker exactly which build's bugs to reach
/// for. [`bind_provenance`] does the binding and refuses anything else.
pub fn provenance_router() -> Router<()> {
    Router::new().route("/provenance", get(provenance_handler))
}

/// Serve [`provenance_router`] on `127.0.0.1:0` and return the address it
/// landed on, with the server task left running. The loopback bind is not
/// configurable here on purpose; see [`provenance_router`].
pub async fn bind_provenance()
-> std::io::Result<(std::net::SocketAddr, tokio::task::JoinHandle<()>)> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let app = provenance_router();
    let task = tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, app).await {
            tracing::debug!(error = %e, "provenance server stopped");
        }
    });
    Ok((addr, task))
}

async fn provenance_handler() -> Response {
    match crate::provenance::Provenance::capture() {
        Some(p) => Json(p).into_response(),
        // A binary that does not know its own origin says so; it never
        // invents one.
        None => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({"error": "no provenance recorded"})),
        )
            .into_response(),
    }
}

#[cfg(test)]
mod provenance_tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// The provenance server binds loopback and only loopback, and answers
    /// with what the binary knows about itself.
    #[tokio::test]
    async fn provenance_is_served_on_loopback_only() {
        let (addr, task) = bind_provenance().await.expect("bind loopback");
        assert!(
            addr.ip().is_loopback(),
            "provenance must never be served on a non-loopback address: {addr}"
        );
        // A bare HTTP/1.1 GET over tokio's TcpStream: reqwest is an optional
        // dependency behind other features, and this test must run under
        // `--features probes` alone.
        let mut stream = tokio::net::TcpStream::connect(addr)
            .await
            .expect("connect to the provenance server");
        stream
            .write_all(b"GET /provenance HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await
            .expect("send the request");
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).await.expect("read the answer");
        let raw = String::from_utf8_lossy(&raw).into_owned();
        let (head, body) = raw.split_once("\r\n\r\n").expect("a response with a body");
        let status_line = head.lines().next().unwrap_or_default();
        let response_status = if status_line.contains("200") {
            StatusCode::OK
        } else if status_line.contains("404") {
            StatusCode::NOT_FOUND
        } else {
            panic!("unexpected status from the provenance server: {status_line}");
        };
        // The test binary is built by cargo with no CELESTIA_BUILD_* in its
        // environment, and build.rs bakes git only when git is present; so
        // either answer is legitimate here, and both must be well-formed.
        if response_status == StatusCode::OK {
            let body: serde_json::Value = serde_json::from_str(body).expect("json");
            assert!(body["branch"].as_str().is_some_and(|s| !s.is_empty()));
            assert!(body["commit"].as_str().is_some_and(|s| !s.is_empty()));
        } else {
            assert_eq!(response_status, StatusCode::NOT_FOUND);
        }
        task.abort();
    }

    /// A non-loopback bind is not offered: the function takes no address,
    /// so the only way to serve provenance is loopback. The e2e test above
    /// asserts the bound address is loopback; this pins the other half, that
    /// the call site cannot choose an address at all.
    #[test]
    fn provenance_bind_takes_no_address() {
        // Takes `()` and nothing else; a future argument would break here.
        let takes_nothing: fn() -> _ = bind_provenance;
        let _ = takes_nothing;
    }
}

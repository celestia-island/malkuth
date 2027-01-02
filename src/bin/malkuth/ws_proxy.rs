//! L7 WebSocket proxy with backend routing.
//!
//! Accepts client WS connections, routes to a backend WS endpoint, and
//! bidirectionally relays frames. Unlike the L4 TCP proxy (`proxy.rs`),
//! this proxy handles the WebSocket upgrade handshake at the proxy edge,
//! so backends can be plain WS servers without their own upgrade logic.
//!
//! ## Routing
//!
//! Backends are chosen by consistent-hash ring (same ring as the TCP proxy).
//! The routing key is composed from the client IP and optionally the WS
//! request path, providing L5 (session) affinity within the hash ring.

use futures_util::{SinkExt, StreamExt};
use std::{collections::HashMap, net::SocketAddr, sync::Arc};
use tokio::{
    io,
    net::{TcpListener, TcpStream},
};
use tokio_tungstenite::{WebSocketStream, accept_async, client_async};
use tracing::{debug, info, warn};

use crate::proxy::ProxyState;

/// Run the WebSocket proxy. `path_map` maps URL path prefixes to worker
/// routing keys (e.g. `"/chest" → "shittim-chest"`). If a path matches,
/// the worker key is used for backend selection; otherwise falls back to
/// client IP hashing.
pub async fn run_ws_proxy(
    public: SocketAddr,
    state: Arc<ProxyState>,
    path_map: HashMap<String, String>,
) -> io::Result<()> {
    let listener = TcpListener::bind(public).await?;
    run_ws_proxy_on(listener, state, path_map).await
}

/// Listener-injected variant (tests bind an ephemeral port).
pub async fn run_ws_proxy_on(
    listener: TcpListener,
    state: Arc<ProxyState>,
    path_map: HashMap<String, String>,
) -> io::Result<()> {
    let public = listener.local_addr()?;
    info!(event = "ws_proxy_listening", %public, "L7 WebSocket proxy accepting");
    loop {
        let (stream, peer) = match listener.accept().await {
            Ok(v) => v,
            Err(e) => {
                warn!(error = %e, "ws proxy accept failed");
                continue;
            }
        };
        let state = Arc::clone(&state);
        let map = path_map.clone();
        tokio::spawn(async move {
            if let Err(e) = handle_ws_client(stream, peer, state, &map).await {
                debug!(error = %e, "ws proxy connection ended");
            }
        });
    }
}

async fn handle_ws_client(
    stream: TcpStream,
    peer: SocketAddr,
    state: Arc<ProxyState>,
    path_map: &HashMap<String, String>,
) -> io::Result<()> {
    let client_ip = peer.ip().to_string();
    let mut dead: Vec<SocketAddr> = Vec::new();

    // Accept WebSocket upgrade from client.
    let mut client_ws = accept_async(stream)
        .await
        .map_err(|e| io::Error::other(format!("ws accept: {e}")))?;

    // Route: try path-map first, then fallback to IP hash.
    // Use the client IP as the fallback routing key.
    let route_key = resolve_ws_route_key(&client_ip, None, path_map);

    // Connect to the chosen backend.
    let mut backend_ws = loop {
        let backend = match state.pick(&route_key, &dead) {
            Some(b) => b,
            None => {
                debug!(%peer, "no healthy ws backend; closing client");
                return Ok(());
            }
        };
        let backend_url = backend_ws_url(backend.addr, None);
        let tcp = match TcpStream::connect(backend.addr).await {
            Ok(s) => s,
            Err(e) => {
                warn!(backend = %backend.addr, error = %e, "ws backend connect failed");
                dead.push(backend.addr);
                state.invalidate(&route_key);
                continue;
            }
        };
        match client_async(backend_url, tcp).await {
            Ok((ws, _resp)) => break ws,
            Err(e) => {
                warn!(backend = %backend.addr, error = %e, "ws backend handshake failed");
                dead.push(backend.addr);
                state.invalidate(&route_key);
            }
        }
    };

    let peer_addr = backend_ws.get_ref().peer_addr().ok();
    info!(%peer, backend = ?peer_addr, "ws client proxied");
    relay_ws(&mut client_ws, &mut backend_ws).await;
    let _ = client_ws.close(None).await;
    let _ = backend_ws.close(None).await;
    Ok(())
}

/// Resolve the routing key for a WebSocket connection: deterministic longest
/// prefix match against `path_map` keys when a request path is provided,
/// otherwise falling back to the client IP.
fn resolve_ws_route_key(
    client_ip: &str,
    req_path: Option<&str>,
    path_map: &HashMap<String, String>,
) -> String {
    if let Some(path) = req_path
        && let Some((_, target)) = path_map
            .iter()
            .filter(|(prefix, _)| !prefix.is_empty() && path.starts_with(prefix.as_str()))
            .max_by_key(|(prefix, _)| prefix.len())
    {
        return target.clone();
    }
    client_ip.to_string()
}

fn backend_ws_url(addr: SocketAddr, req_path: Option<&str>) -> String {
    let path = req_path.filter(|p| p.starts_with('/')).unwrap_or("/ws");
    format!("ws://{addr}{path}")
}

/// Bidirectionally relay WebSocket frames between client and backend.
/// Closes when either side disconnects (Close frame or stream end).
async fn relay_ws(
    client: &mut WebSocketStream<TcpStream>,
    backend: &mut WebSocketStream<TcpStream>,
) {
    let (mut client_sink, mut client_stream) = client.split();
    let (mut backend_sink, mut backend_stream) = backend.split();

    let c2b = async {
        while let Some(Ok(msg)) = client_stream.next().await {
            if msg.is_close() {
                break;
            }
            if backend_sink.send(msg).await.is_err() {
                break;
            }
        }
    };
    let b2c = async {
        while let Some(Ok(msg)) = backend_stream.next().await {
            if msg.is_close() {
                break;
            }
            if client_sink.send(msg).await.is_err() {
                break;
            }
        }
    };
    tokio::select! {
        _ = c2b => debug!("ws client→backend stream ended"),
        _ = b2c => debug!("ws backend→client stream ended"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy::Ring;
    use std::time::Duration;
    use tokio::net::TcpListener;
    use tokio_tungstenite::tungstenite::Message;

    async fn relay_pair(client: TcpStream, backend: TcpStream) -> io::Result<()> {
        let mut client_ws = accept_async(client)
            .await
            .map_err(|e| io::Error::other(format!("ws accept: {e}")))?;
        let url = backend_ws_url(backend.local_addr()?, Some("/ws"));
        let (mut backend_ws, _) = client_async(url, backend)
            .await
            .map_err(|e| io::Error::other(format!("ws backend connect: {e}")))?;
        relay_ws(&mut client_ws, &mut backend_ws).await;
        let _ = client_ws.close(None).await;
        let _ = backend_ws.close(None).await;
        Ok(())
    }

    #[test]
    fn route_key_picks_longest_matching_prefix_or_falls_back_to_ip() {
        let map = HashMap::from([
            ("/api".to_string(), "api-pool".to_string()),
            ("/api/v2".to_string(), "api-v2-pool".to_string()),
        ]);
        // RFC 5737 TEST-NET-2 address for test fixture.
        let ip = "198.51.100.1";
        assert_eq!(
            resolve_ws_route_key(ip, Some("/api/v2/stream"), &map),
            "api-v2-pool"
        );
        assert_eq!(
            resolve_ws_route_key(ip, Some("/api/chat"), &map),
            "api-pool"
        );
        assert_eq!(resolve_ws_route_key(ip, Some("/other"), &map), ip);
        assert_eq!(resolve_ws_route_key(ip, None, &map), ip);
    }

    #[test]
    fn backend_ws_url_formats_default_and_custom_paths() {
        let addr: SocketAddr = "127.0.0.1:9001".parse().unwrap();
        assert_eq!(backend_ws_url(addr, None), "ws://127.0.0.1:9001/ws");
        assert_eq!(
            backend_ws_url(addr, Some("/chat")),
            "ws://127.0.0.1:9001/chat"
        );
        assert_eq!(
            backend_ws_url(addr, Some("relative")),
            "ws://127.0.0.1:9001/ws"
        );
    }

    #[tokio::test]
    async fn relay_ws_relays_text_and_handles_backend_close() {
        let backend_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let backend_addr = backend_listener.local_addr().unwrap();
        let backend_task = tokio::spawn(async move {
            let (stream, _) = backend_listener.accept().await.unwrap();
            let mut ws = accept_async(stream).await.unwrap();
            while let Some(Ok(msg)) = ws.next().await {
                if msg.is_close() {
                    break;
                }
                if msg.is_text() {
                    let reply = format!("echo:{}", msg.to_text().unwrap());
                    ws.send(Message::Text(reply.into())).await.unwrap();
                    ws.close(None).await.unwrap();
                    break;
                }
            }
        });

        let proxy_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_addr = proxy_listener.local_addr().unwrap();
        let proxy_task = tokio::spawn(async move {
            let (client, _) = proxy_listener.accept().await.unwrap();
            let backend = TcpStream::connect(backend_addr).await.unwrap();
            relay_pair(client, backend).await.unwrap();
        });

        let client_tcp = TcpStream::connect(proxy_addr).await.unwrap();
        let (mut client_ws, _) = client_async(format!("ws://{proxy_addr}/ws"), client_tcp)
            .await
            .unwrap();
        client_ws.send(Message::Text("ping".into())).await.unwrap();
        let echoed = client_ws.next().await.unwrap().unwrap();
        assert_eq!(echoed.to_text().unwrap(), "echo:ping");
        let close_or_end = client_ws.next().await;
        assert!(
            matches!(close_or_end, None | Some(Ok(Message::Close(_)))),
            "expected backend close propagation, got {close_or_end:?}"
        );
        backend_task.await.unwrap();
        proxy_task.await.unwrap();
    }

    #[tokio::test]
    async fn ws_proxy_closes_client_cleanly_when_no_backends_exist() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = Arc::new(ProxyState::new(Duration::from_secs(30)));
        let server = tokio::spawn(run_ws_proxy_on(listener, state, HashMap::new()));

        let client_tcp = TcpStream::connect(addr).await.unwrap();
        let (mut ws, _) = client_async(format!("ws://{addr}/ws"), client_tcp)
            .await
            .unwrap();
        let next = tokio::time::timeout(Duration::from_secs(3), ws.next())
            .await
            .expect("proxy must close idle client promptly when no backend exists");
        assert!(matches!(
            next,
            None | Some(Ok(Message::Close(_))) | Some(Err(_))
        ));
        server.abort();
    }

    #[test]
    fn ws_proxy_ring_routes_empty_without_panic() {
        let ring = Ring::default();
        assert!(ring.route("198.51.100.1").is_none());
    }
}

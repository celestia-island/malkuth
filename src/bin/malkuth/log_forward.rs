//! Pod stdout/stderr forwarding (P76 stream D).
//!
//! #61 piped the supervised child's stdio into an in-memory 500-line ring
//! (`runtime_log`) for the info-page VTTY — but nothing ever re-emitted
//! those lines to tracing, so the child's logs NEVER reached journald.
//! Production impact (2026-08-26 incident review): the chest pod behind
//! `malkuth --singleton` had zero server-side observability.
//!
//! `forward` keeps the ring capture intact (VTTY + pool tests depend on
//! it) and additionally re-emits every line through tracing under the
//! dedicated `malkuth::pod` target, so operators get child logs in
//! `journalctl -u <unit>` and can still silence them selectively with
//! `RUST_LOG=info,malkuth::pod=off`.
//!
//! Robustness contract: the reader NEVER stops draining — a chatty child
//! can never block on pipe backpressure. Under flood, individual lines are
//! dropped beyond the rate limit and summarized every few seconds, while
//! draining continues unconditionally.

use std::sync::{Arc, Mutex};

use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tracing::{info, warn};

/// Truncate any single line beyond this (char boundary) before logging.
const MAX_LINE_BYTES: usize = 8 * 1024;

/// Per pod-stream emission budget: lines/sec before dropping begins.
///
/// Configurable via `MALKUTH_LOG_RATE_LIMIT_PER_SEC` (vecfix-⑧: a
/// tracing-heavy child — e.g. scepter's per-request INFO lines under a
/// panel poll — sheds at the 200/sec default, and operators reading
/// journald lose events with no local evidence; the ring keeps the
/// full tail, but journald is what everyone greps). An explicit
/// numeric value wins (clamped to ≥ 1 — "0" means "1 line/sec");
/// ANY parse failure (typo, empty, negative, overflow) keeps the
/// 200 default — a misconfigured value never silently starves the
/// journal budget.
fn parse_rate_limit_per_sec(raw: Option<&str>) -> u32 {
    // Only an EXPLICIT numeric value departs from the default: parse
    // failures (typo, empty, negative, overflow) fall back to 200 — a
    // misconfigured value silently degrading the budget to 1 line/sec
    // would starve journald 200× below default with no error anywhere
    // (review R2 S1). "0" is honored as an explicit floor request and
    // clamped to 1.
    raw.and_then(|v| v.trim().parse::<u32>().ok())
        .map(|n| n.max(1))
        .unwrap_or(200)
}

fn rate_limit_per_sec() -> u32 {
    parse_rate_limit_per_sec(
        std::env::var("MALKUTH_LOG_RATE_LIMIT_PER_SEC")
            .ok()
            .as_deref(),
    )
}

/// How often a drop summary is emitted while the limit is tripped.
const SUMMARY_EVERY: std::time::Duration = std::time::Duration::from_secs(5);

/// Ring capacity kept in sync with the pool's historical 500-line cap.
/// The maximum size of one log line pushed to the ring (audit
/// malkuth-R1-8): a runaway child can emit megabyte-long lines and OOM
/// the supervisor. Truncated lines get a `…` marker.
const MAX_LOG_LINE_BYTES: usize = 64 * 1024;

const RING_MAX_LINES: usize = 500;

/// Spawn the forwarding task for one child stream.
///
/// `kind` is "stdout"/"stderr" — carried in the log field so the two
/// streams (two tasks) stay distinguishable despite loose interleaving.
pub(crate) fn forward(
    stream: impl AsyncRead + Unpin + Send + 'static,
    pod: usize,
    kind: &'static str,
    runtime_log: Arc<Mutex<Vec<String>>>,
) {
    tokio::spawn(async move {
        let mut lines = BufReader::new(stream).lines();
        // Sliding-window rate limiter state.
        let mut window_start = std::time::Instant::now();
        let mut window_count: u32 = 0;
        let mut limit_per_sec = rate_limit_per_sec();
        let mut dropped_since_summary: u64 = 0;
        let mut last_summary = std::time::Instant::now();

        loop {
            let line = match lines.next_line().await {
                Ok(Some(l)) => l,
                Ok(None) => break,  // child closed the stream (exit)
                Err(_) => continue, // transient read error; keep draining
            };
            let t = line.trim();
            if t.is_empty() {
                continue;
            }

            // Ring capture first — unconditional, even when rate-limited,
            // so the VTTY view is unaffected by journald-side shedding.
            // Audit malkuth-R2-1: the R1-8 fix was dead code — the
            // untruncated line was pushed BEFORE the truncation ran on a
            // shadowed (never-used) copy, so a runaway child's megabyte
            // line still entered the ring. Truncate FIRST, then push.
            let ring_line = match truncate_on_char_boundary_with_limit(t, MAX_LOG_LINE_BYTES) {
                Some(prefix) => {
                    let mut cut = String::with_capacity(prefix.len() + '…'.len_utf8());
                    cut.push_str(prefix);
                    cut.push('…');
                    cut
                }
                None => t.to_string(),
            };
            if let Ok(mut g) = runtime_log.lock() {
                if g.len() >= RING_MAX_LINES {
                    if RING_MAX_LINES > 1 {
                        let excess = g.len() + 1 - RING_MAX_LINES;
                        g.drain(..excess);
                    } else {
                        g.clear();
                    }
                }
                g.push(ring_line);
            }

            // Rate-limit only the tracing emission.
            let now = std::time::Instant::now();
            if now.duration_since(window_start) >= std::time::Duration::from_secs(1) {
                window_start = now;
                window_count = 0;
                limit_per_sec = rate_limit_per_sec();
            }
            if window_count >= limit_per_sec {
                dropped_since_summary += 1;
                if now.duration_since(last_summary) >= SUMMARY_EVERY {
                    warn!(
                        target: "malkuth::pod",
                        pod,
                        stream = kind,
                        dropped = dropped_since_summary,
                        "child output rate-limited (draining continues)"
                    );
                    dropped_since_summary = 0;
                    last_summary = now;
                }
                continue;
            }
            window_count += 1;

            let line_out = truncate_on_char_boundary_with_limit(t, MAX_LINE_BYTES).unwrap_or(t);
            info!(
                target: "malkuth::pod",
                pod,
                stream = kind,
                "[pod:{pod}] {line_out}"
            );
        }

        if dropped_since_summary > 0 {
            warn!(
                target: "malkuth::pod",
                pod,
                stream = kind,
                dropped = dropped_since_summary,
                "child output rate-limited (final summary)"
            );
        }
    });
}

/// Truncate `s` to at most `max_bytes` on a UTF-8 char boundary.
/// Returns `None` when `s` already fits within `max_bytes`, or `Some(prefix)`
/// when truncation occurred so callers can append a truncation marker without
/// risking a panic on multi-byte UTF-8 characters straddling the byte cap.
fn truncate_on_char_boundary_with_limit(s: &str, max_bytes: usize) -> Option<&str> {
    if s.len() <= max_bytes {
        return None;
    }
    let mut cut = max_bytes;
    while cut > 0 && !s.is_char_boundary(cut) {
        cut -= 1;
    }
    Some(&s[..cut])
}

/// Cap at MAX_LINE_BYTES on a char boundary. (journald itself caps ~48 KiB;
/// this keeps lines tame long before that.)
#[cfg(test)]
fn truncate_on_char_boundary(s: &str) -> &str {
    truncate_on_char_boundary_with_limit(s, MAX_LINE_BYTES).unwrap_or(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::duplex;

    #[tokio::test]
    async fn forwards_lines_to_ring_and_never_blocks() {
        let (mut client, server) = duplex(64 * 1024);
        let ring: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let ring2 = Arc::clone(&ring);
        forward(server, 0, "stdout", ring2);

        use tokio::io::AsyncWriteExt;
        client.write_all(b"hello pod\n\n  \nworld\n").await.unwrap();
        // Give the reader task a beat.
        for _ in 0..50 {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            if ring.lock().unwrap().len() >= 2 {
                break;
            }
        }
        let g = ring.lock().unwrap();
        assert_eq!(g.len(), 2, "empty/blank lines skipped: {g:?}");
        assert_eq!(g[0], "hello pod");
        assert_eq!(g[1], "world");
    }

    #[tokio::test]
    async fn flood_keeps_draining_and_caps_ring() {
        let (mut client, server) = duplex(64 * 1024);
        let ring: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        forward(server, 1, "stdout", Arc::clone(&ring));

        use tokio::io::AsyncWriteExt;
        // 2000 lines, way past the rate limit and the ring cap. The writer
        // must never block: the reader keeps draining regardless of the
        // emission limit.
        let mut payload = String::new();
        for i in 0..2000 {
            payload.push_str(&format!("line-{i}\n"));
        }
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            client.write_all(payload.as_bytes()),
        )
        .await
        .expect("writer must not block on a rate-limited reader")
        .expect("write must succeed");

        // Wait for the ring to cap out.
        for _ in 0..100 {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            if ring.lock().unwrap().len() == RING_MAX_LINES {
                break;
            }
        }
        let len = ring.lock().unwrap().len();
        assert_eq!(
            len, RING_MAX_LINES,
            "ring capped at {RING_MAX_LINES}: {len}"
        );
        // The ring holds the TAIL (oldest evicted).
        let tail = ring.lock().unwrap().last().unwrap().clone();
        assert!(
            tail.starts_with("line-19"),
            "ring holds the tail, got {tail:?}"
        );
    }

    #[test]
    fn truncation_respects_char_boundary() {
        let s = "x".repeat(MAX_LINE_BYTES + 100);
        let t = truncate_on_char_boundary(&s);
        assert!(t.len() <= MAX_LINE_BYTES);
        assert!(s.is_char_boundary(t.len()));
        // ASCII stays exact.
        assert_eq!(truncate_on_char_boundary("short"), "short");
    }

    #[test]
    fn parse_rate_limit_per_sec_clamps_zero_and_rejects_invalid() {
        assert_eq!(parse_rate_limit_per_sec(None), 200);
        assert_eq!(parse_rate_limit_per_sec(Some("")), 200);
        assert_eq!(parse_rate_limit_per_sec(Some("   ")), 200);
        assert_eq!(parse_rate_limit_per_sec(Some("0")), 1);
        assert_eq!(parse_rate_limit_per_sec(Some(" 00 ")), 1);
        assert_eq!(parse_rate_limit_per_sec(Some("1")), 1);
        assert_eq!(parse_rate_limit_per_sec(Some(" 500 ")), 500);
        assert_eq!(parse_rate_limit_per_sec(Some("-5")), 200);
        assert_eq!(parse_rate_limit_per_sec(Some("abc")), 200);
        assert_eq!(parse_rate_limit_per_sec(Some("999999999999999999999")), 200);
    }

    #[test]
    fn truncation_backs_up_over_multibyte_utf8_chars() {
        // Each 4-byte emoji straddling or landing past the cap must back up
        // to a valid UTF-8 char boundary instead of panicking in String::truncate.
        let s = "🔥".repeat(10); // 40 bytes
        for cap in 0..=s.len() {
            let prefix = truncate_on_char_boundary_with_limit(&s, cap).unwrap_or(&s);
            assert!(prefix.len() <= cap);
            assert!(s.is_char_boundary(prefix.len()));
            assert_eq!(prefix.len() % 4, 0);
        }
        assert_eq!(truncate_on_char_boundary_with_limit(&s, 5), Some("🔥"));
        assert_eq!(truncate_on_char_boundary_with_limit(&s, 6), Some("🔥"));
        assert_eq!(truncate_on_char_boundary_with_limit(&s, 7), Some("🔥"));
        assert_eq!(truncate_on_char_boundary_with_limit(&s, 8), Some("🔥🔥"));
    }

    #[tokio::test]
    async fn multibyte_line_exceeding_ring_cap_truncates_without_panicking() {
        let (mut client, server) = duplex(256 * 1024);
        let ring: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        forward(server, 2, "stdout", Arc::clone(&ring));

        use tokio::io::AsyncWriteExt;
        // Place a 4-byte UTF-8 character directly across MAX_LOG_LINE_BYTES (65536)
        // so a naive byte-index String::truncate(MAX_LOG_LINE_BYTES) panics.
        let mut huge = "a".repeat(MAX_LOG_LINE_BYTES - 2);
        huge.push('🔥');
        huge.push_str("中文尾\n");
        // Also exercise a multi-byte char straddling MAX_LINE_BYTES (8192).
        let mut trace_huge = "b".repeat(MAX_LINE_BYTES - 1);
        trace_huge.push('€');
        trace_huge.push_str("end\n");

        client
            .write_all(format!("{huge}{trace_huge}after\n").as_bytes())
            .await
            .unwrap();
        drop(client);

        for _ in 0..100 {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            if ring.lock().unwrap().len() >= 3 {
                break;
            }
        }
        let g = ring.lock().unwrap();
        assert_eq!(
            g.len(),
            3,
            "all lines including truncated multibyte must land: {g:?}"
        );
        assert!(
            g[0].ends_with('…'),
            "oversized ring line must carry ellipsis"
        );
        assert!(g[0].len() <= MAX_LOG_LINE_BYTES + '…'.len_utf8());
        assert!(std::str::from_utf8(g[0].as_bytes()).is_ok());
        assert!(g[0].starts_with("aaa"));
        assert_eq!(g[2], "after");
    }
}

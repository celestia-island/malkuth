//! Command-line interface for the `malkuth` watchdog binary.
//!
//! `malkuth [--watch PATH]... [--proxy PUBLIC:LO-HI] [--pod-count N] -- <cmd>…`
//!
//! Wraps any program (even one that does not use the malkuth library) with:
//! - a pod pool of N parallel instances,
//! - a file watcher that triggers rolling restarts,
//! - an L4 TCP reverse proxy with sticky (client-IP) routing.

use std::path::PathBuf;

use clap::Parser;

/// `malkuth` — watchdog-style process supervisor + sticky reverse proxy.
#[derive(Debug, Clone, Parser)]
#[command(
    name = "malkuth",
    version,
    about = "Wrap any program with a supervised pod pool, file watching and a sticky reverse proxy."
)]
pub struct Args {
    /// Paths to watch for changes (repeatable). A change triggers a rolling
    /// restart of the pods, one at a time.
    #[arg(long = "watch", value_name = "PATH")]
    pub watch: Vec<PathBuf>,

    /// Shell command to run before restarting after a file change.
    /// Example: `--build "vite build"`. If the command exits non-zero,
    /// the restart is skipped.
    #[arg(long = "build", value_name = "CMD")]
    pub build: Option<String>,

    /// Named build stage `NAME=CMD` (repeatable). Stages run sequentially
    /// after a trigger; the first non-zero exit stops the pipeline and skips
    /// the restart (and the install hook). `--build` is the single anonymous
    /// stage — the two flags are mutually exclusive.
    #[arg(
        long = "build-stage",
        value_name = "NAME=CMD",
        conflicts_with = "build"
    )]
    pub build_stage: Vec<String>,

    /// Privileged install hook (shell command) run after all build stages
    /// succeeded — typically `sudo /usr/local/lib/<svc>/install.sh`, a
    /// sudoers-narrowed root helper that copies the artifact into the deploy
    /// path. Its failure counts as a pipeline failure (no restart).
    #[arg(long = "install", value_name = "CMD")]
    pub install: Option<String>,

    /// Poll a git remote for ref movement, e.g.
    /// `--watch-remote https://github.com/org/repo.git#master`. A new upstream
    /// SHA triggers the same build pipeline as a file change (local checkout
    /// paths work too). The first poll only primes the baseline.
    #[arg(long = "watch-remote", value_name = "URL#REF")]
    pub watch_remote: Option<String>,

    /// `git ls-remote` poll interval for `--watch-remote`, in seconds
    /// (default: 300; clamped to a 10 s minimum).
    #[arg(long = "remote-poll-secs", default_value = "300")]
    pub remote_poll_secs: u64,

    /// While this file exists, triggers (build + restart) are skipped — the
    /// manual-deploy handshake for operators and other agents.
    #[arg(long = "pause-file", value_name = "PATH")]
    pub pause_file: Option<PathBuf>,

    /// Exclusive flock held for the pipeline's duration so several
    /// supervised units (or external build scripts) sharing one source
    /// checkout cannot interleave builds. A busy lock skips the trigger.
    #[arg(long = "build-lock", value_name = "PATH")]
    pub build_lock: Option<PathBuf>,

    /// File-change debounce window in seconds (default: 3).
    #[arg(long = "debounce", default_value = "3")]
    pub debounce: u64,

    /// Reverse-proxy spec `PUBLIC:LO-HI`, e.g. `3000:3000-3999`. The CLI listens
    /// on PUBLIC and forwards to the pods' backend ports, which are assigned
    /// from the inclusive range LO..=HI (skipping PUBLIC itself). Sticky by
    /// client IP via consistent hashing.
    #[arg(long = "proxy", value_name = "PUBLIC:LO-HI")]
    pub proxy: Option<String>,

    /// Number of parallel pod instances to run (load balancing / gray release).
    #[arg(long = "pod-count", default_value = "1")]
    pub pod_count: usize,

    /// Host the proxy binds and that pods report as their backend address.
    #[arg(long = "host", default_value = "127.0.0.1")]
    pub host: String,

    /// Environment variable through which the assigned backend port is handed
    /// to the wrapped program (the program is expected to listen on it).
    #[arg(long = "port-env", default_value = "PORT")]
    pub port_env: String,

    /// Seconds a sticky client→backend mapping is preserved even if the ring
    /// shifts (best-effort; a dead backend is re-mapped immediately).
    #[arg(long = "sticky-ttl-secs", default_value = "300")]
    pub sticky_ttl_secs: u64,

    /// Graceful drain budget (seconds) given to a pod before SIGKILL on restart.
    #[arg(long = "drain-secs", default_value = "8")]
    pub drain_secs: u64,

    /// Before draining a pod for a rolling restart, poll the pod's `/health`
    /// endpoint and wait while it reports in-flight turns, so a busy pod is
    /// not killed mid-turn (default: 120; `0` disables the probe entirely —
    /// the escape hatch for time-critical rollouts). `0` switches off only the
    /// probe: the duplicate-trigger coalescing that landed alongside it still
    /// runs at all three discard sites, so a pod restarted twice in quick
    /// succession still drains once, not twice — one drain round fewer than
    /// before the flag existed, never more.
    /// Every probe failure (connection refused, timeout, non-200, malformed
    /// body) is treated as idle: the probe can delay a restart, never block it.
    #[arg(long = "busy-wait-secs", default_value = "120")]
    pub busy_wait_secs: u64,

    /// Ensure only one malkuth instance runs per proxy port.
    /// Same binary mtime → refuses to start. Different mtime → kills old instance.
    #[arg(long = "singleton")]
    pub singleton: bool,

    /// Proxy type: "tcp" (L4, default), "ws" (L7 WebSocket), "ipc" (Unix socket → TCP).
    #[arg(long = "proxy-type", default_value = "tcp")]
    pub proxy_type: String,

    /// IPC socket path when --proxy-type=ipc (e.g. "ipc:/tmp/malkuth.sock").
    #[arg(long = "ipc-path")]
    pub ipc_path: Option<String>,

    /// Take over a listener fd inherited via fork+exec from a previous malkuth
    /// instance (e.g. `--takeover LISTEN_FD=5`). Used during self-update.
    #[arg(long = "takeover")]
    pub takeover: Option<String>,

    /// Path to a new malkuth binary for zero-downtime self-update.
    #[cfg_attr(windows, allow(dead_code))]
    #[arg(long = "self-update", value_name = "PATH")]
    pub self_update: Option<String>,

    /// Enable an HTTP info page on the given port. Serves a status page
    /// showing the Malkuth version and current task in the browser's locale.
    #[arg(long = "info-port", value_name = "PORT")]
    pub info_port: Option<u16>,

    /// Hide internal details (proxy, watch paths) from the info page.
    /// Useful in production to avoid leaking infrastructure topology.
    #[arg(long = "release", short = 'r')]
    pub release: bool,

    /// Show a landing-style info page (even when backends are healthy) that
    /// displays each supervised binary's compile timestamp and SHA-256 hash,
    /// then auto-redirects after a short countdown. The countdown can be
    /// cancelled via a button which then becomes "refresh now".
    #[arg(long = "info-landing")]
    pub info_landing: bool,

    /// Enable HTTP reverse-proxy mode on the info port. When a backend pod
    /// is healthy, requests are forwarded to the given URL; otherwise the
    /// info/landing page is shown. Example: `--serve http://127.0.0.1:8425`.
    ///
    /// Backend state is probed periodically with plain-HTTP `GET /readyz`
    /// (k8s-style): connection failure shows an offline notice; a 503
    /// readiness response shows a starting-up notice; any other HTTP
    /// response counts as reachable. HTTPS backends cannot be probed.
    ///
    /// The door also derives a build token from the backend's served `/`
    /// document (SHA-256 of the HTML) and mirrors it into the client's
    /// `__malkuth_nonce` cookie. A client whose cookie matches the current
    /// token is forwarded immediately; a client without a token (first
    /// visit) or with a token from an earlier build (the backend was
    /// rebuilt) first sees the landing page once — its countdown then
    /// re-enters the fresh build. Non-document API/XHR traffic is always
    /// forwarded so previous-build sessions keep working across a rebuild.
    #[arg(long = "serve", value_name = "URL")]
    pub serve: Option<String>,

    /// Restrict `--serve` forwarding to requests whose Host header matches
    /// one of the given values (repeatable). If empty, all hosts are served.
    #[arg(long = "serve-host", value_name = "HOST")]
    pub serve_host: Vec<String>,

    /// Enable automatic database backups (`pg_dump -Fc`) into DIR. Databases
    /// are discovered from `--db-backup-uri` plus the process environment's
    /// `DATABASE_URL` / `*_DATABASE_URL` variables (systemd `Environment=`
    /// provides these naturally). Backups run at startup and then daily at
    /// 02:00 local time.
    #[arg(long = "db-backup-dir", value_name = "DIR")]
    pub db_backup_dir: Option<PathBuf>,

    /// Keep at most N dump files per database (default: 14).
    #[arg(long = "db-backup-retain", default_value = "14")]
    pub db_backup_retain: usize,

    /// Encrypt every dump with `age -r <RECIPIENT>` (writes `.dump.age`).
    /// Recommended for compliance-sensitive data (real-name, reports).
    #[arg(long = "db-backup-key", value_name = "RECIPIENT")]
    pub db_backup_key: Option<String>,

    /// Database URL to back up (repeatable). Defaults to the discovered
    /// environment URLs.
    #[arg(long = "db-backup-uri", value_name = "URI")]
    pub db_backup_uri: Vec<String>,

    /// The command to run (everything after `--`), e.g. `-- cargo run`.
    #[arg(last = true, allow_hyphen_values = true)]
    pub command: Vec<String>,
}

/// Parsed `--proxy` spec.
#[derive(Debug, Clone, Copy)]
pub struct ProxySpec {
    /// Public-facing port the proxy listens on.
    pub public_port: u16,
    /// Inclusive lower bound of the backend port range.
    pub range_lo: u16,
    /// Inclusive upper bound of the backend port range.
    pub range_hi: u16,
}

impl ProxySpec {
    pub fn parse(s: &str) -> Result<Self, String> {
        let (pub_s, range_s) = s
            .split_once(':')
            .ok_or_else(|| format!("--proxy must look like PUBLIC:LO-HI (got `{s}`)"))?;
        let public_port: u16 = pub_s
            .parse()
            .map_err(|_| format!("invalid public port `{pub_s}`"))?;
        let (lo_s, hi_s) = range_s
            .split_once('-')
            .ok_or_else(|| format!("backend range must look like LO-HI (got `{range_s}`)"))?;
        let range_lo: u16 = lo_s
            .parse()
            .map_err(|_| format!("invalid range lo `{lo_s}`"))?;
        let range_hi: u16 = hi_s
            .parse()
            .map_err(|_| format!("invalid range hi `{hi_s}`"))?;
        if range_hi < range_lo {
            return Err(format!("range hi {range_hi} < lo {range_lo}"));
        }
        Ok(Self {
            public_port,
            range_lo,
            range_hi,
        })
    }

    /// Iterate candidate backend ports, skipping the public port.
    pub fn backend_ports(&self) -> impl Iterator<Item = u16> {
        (self.range_lo..=self.range_hi).filter(move |p| *p != self.public_port)
    }

    /// The landing page's proxy line, built at the string's birthplace. The
    /// public side always reads `0.0.0.0:PORT` (the door's bind host is an
    /// operator concern the page never carried), and the backend range
    /// collapses a single-port range to its port alone (`→ 3005`) while a
    /// real multi-port range keeps the `lo-hi` spelling (`→ 3005-3010`).
    /// Both landing surfaces render this string verbatim, so the collapse
    /// has to happen HERE — the downstream parsers only split at the arrow.
    pub fn endpoint_label(&self) -> String {
        let backend = if self.range_lo == self.range_hi {
            self.range_lo.to_string()
        } else {
            format!("{}-{}", self.range_lo, self.range_hi)
        };
        format!("0.0.0.0:{} → {}", self.public_port, backend)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_proxy_spec() {
        let s = ProxySpec::parse("3000:3000-3999").unwrap();
        assert_eq!(s.public_port, 3000);
        assert_eq!(s.range_lo, 3000);
        assert_eq!(s.range_hi, 3999);
        let ports: Vec<u16> = s.backend_ports().take(5).collect();
        assert_eq!(ports, vec![3001, 3002, 3003, 3004, 3005]);
    }

    #[test]
    fn parse_rejects_bad() {
        assert!(ProxySpec::parse("3000").is_err());
        assert!(ProxySpec::parse("3000:4000-3999").is_err());
    }

    /// The landing page's proxy line: a single-port range reads as its port
    /// alone (`→ 3005`, never `3005-3005`) and only a real range keeps
    /// `lo-hi`. Pins the birthplace collapse — PR #219's mutation round
    /// showed a revert here used to go unnoticed by a fully green suite.
    #[test]
    fn endpoint_label_collapses_a_single_port_range() {
        let s = ProxySpec::parse("3095:3005-3005").unwrap();
        assert_eq!(s.endpoint_label(), "0.0.0.0:3095 → 3005");
        let s = ProxySpec::parse("3095:3005-3010").unwrap();
        assert_eq!(s.endpoint_label(), "0.0.0.0:3095 → 3005-3010");
        // The public side stays `0.0.0.0:` regardless of the range shape.
        let s = ProxySpec::parse("8080:8080-8081").unwrap();
        assert_eq!(s.endpoint_label(), "0.0.0.0:8080 → 8080-8081");
    }

    /// Pin the busy-wait contract: the flag defaults to 120 (wait up to two
    /// minutes for in-flight turns) and `--busy-wait-secs 0` parses as the
    /// explicit opt-out (the probe is skipped; only the probe — duplicate
    /// triggers are still coalesced).
    #[test]
    fn busy_wait_secs_defaults_to_120_and_zero_disables() {
        let args = Args::parse_from(["malkuth", "--", "sleep", "1"]);
        assert_eq!(args.busy_wait_secs, 120);
        let args = Args::parse_from(["malkuth", "--busy-wait-secs", "0", "--", "sleep", "1"]);
        assert_eq!(args.busy_wait_secs, 0);
        let args = Args::parse_from(["malkuth", "--busy-wait-secs", "30", "--", "sleep", "1"]);
        assert_eq!(args.busy_wait_secs, 30);
    }
}

//! malkuth's deployment settings, read from one configuration file.
//!
//! Before this module each of these was an ad-hoc environment read buried in
//! the module that happened to need it. They now come from a
//! [`kirino_config::ConfigStore`] — the family's one configuration entry point
//! (one explicit file, `age:v1:` values, unknown-key guard, hot reload) — which
//! the binary installs once at startup:
//!
//! ```no_run
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! // `MALKUTH_CONFIG=/etc/celestia/malkuth.toml`
//! let store = malkuth::deployment::load()?;
//! // Install once, early; it only fails when another store got there first.
//! let _ = malkuth::deployment::install(store);
//! # Ok(()) }
//! ```
//!
//! # The cut is deliberate
//!
//! `gate.journal` and `lock.dir` have **no environment slot**: an operator who
//! still sets `MALKUTH_GATE_JOURNAL` / `MALKUTH_LOCK_DIR` gets the default, not
//! their value. Keeping both paths alive would leave two sources of truth, and
//! the family ruling is a hard cut rather than a compatibility window.
//! `proxy.max_body_bytes` is the one exception: two live services pin 16 MiB
//! through a systemd drop-in, and silently shrinking a live cap to the 1 MiB
//! default is a behaviour change no operator asked for. It keeps its
//! environment slot until those drop-ins move to a config file (recorded as the
//! follow-up), and the file still wins over it.
//!
//! # Embedders
//!
//! A library consumer that never calls [`install`] reads today's defaults
//! (in-memory journal, the platform lock directory, the 1 MiB cap) — the same
//! values the environment-less default produced before. Nothing here reads the
//! process environment behind your back.

use std::path::PathBuf;
use std::sync::OnceLock;

use kirino_config::{ConfigError, ConfigStore, KeySpec, Schema};

/// The environment variable naming the configuration file (the A-class boot
/// root: which file to read).
pub const CONFIG_ENV: &str = "MALKUTH_CONFIG";

/// Key: path of the gate-approval journal. Unset means the in-memory sink.
pub const JOURNAL: &str = "gate.journal";

/// Key: directory holding the singleton lock files. Unset means the platform
/// default (`/run/malkuth/locks` on Unix).
pub const LOCK_DIR: &str = "lock.dir";

/// Key: the info page's proxy request-body cap, in bytes.
pub const MAX_BODY: &str = "proxy.max_body_bytes";

/// The environment variable that still carries [`MAX_BODY`] — see the module
/// docs for why this one keeps its slot.
pub const MAX_BODY_ENV: &str = "MALKUTH_PROXY_MAX_BODY_BYTES";

/// malkuth's declared keys.
///
/// ```
/// # use kirino_config::Schema;
/// let schema = malkuth::deployment::schema();
/// assert!(schema.validate().is_ok());
/// assert_eq!(schema.keys().len(), 3);
/// ```
#[must_use]
pub fn schema() -> Schema {
    Schema::new(vec![
        // Hard cut: no `.env(..)` slot for these two.
        KeySpec::plain(JOURNAL),
        KeySpec::plain(LOCK_DIR),
        // Deployment shape with two live consumers; see the module docs.
        KeySpec::plain(MAX_BODY).env(MAX_BODY_ENV),
    ])
}

/// Read the configuration file named by [`CONFIG_ENV`].
///
/// A missing file is not an error (every key falls back to its default), but a
/// malformed one, an unknown key, or a value that will not decrypt **is** — the
/// caller is expected to abort startup rather than run on a half-understood
/// configuration.
pub fn load() -> Result<ConfigStore, ConfigError> {
    ConfigStore::builder()
        .schema(schema())
        .file_from_env(CONFIG_ENV)
        .load()
}

/// Install the store for the process. Call once, early.
///
/// Returns the store back when one was already installed, so the caller can
/// tell "someone else won" from "install failed". (`Option` rather than
/// `Result`: `ConfigStore` is a large value and clippy's `result_large_err`
/// forbids shipping it inside an `Err`.)
pub fn install(store: ConfigStore) -> Option<ConfigStore> {
    STORE.set(store).err()
}

/// The installed store, if [`install`] ran.
#[must_use]
pub fn store() -> Option<&'static ConfigStore> {
    STORE.get()
}

/// One resolved value from the installed store.
fn value(key: &str) -> Option<String> {
    store()?.plain(key)
}

/// The gate-approval journal path, when configured.
///
/// Text rather than [`PathBuf`] because the gate's registry takes a path
/// string and does its own platform handling; converting here would only add
/// a lossy round trip.
#[must_use]
pub fn journal_path() -> Option<String> {
    value(JOURNAL)
        .map(|raw| raw.trim().to_string())
        .filter(|raw| !raw.is_empty())
}

/// The lock directory, when configured. `None` means "use the platform
/// default", which the caller owns.
#[must_use]
pub fn lock_dir() -> Option<PathBuf> {
    value(LOCK_DIR)
        .map(|raw| raw.trim().to_string())
        .filter(|raw| !raw.is_empty())
        .map(PathBuf::from)
}

/// The raw body-cap override, when configured. Parsing stays with the caller
/// that already owns the rules and the warnings.
#[must_use]
pub fn max_body_bytes_raw() -> Option<String> {
    value(MAX_BODY)
}

static STORE: OnceLock<ConfigStore> = OnceLock::new();

#[cfg(test)]
mod tests {
    // The env is process-global: the tests here that touch MALKUTH_CONFIG or
    // MAX_BODY_ENV serialise on this lock.
    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    use super::*;

    /// `load()` must REFUSE a malformed file — the exit-78 contract main
    /// relies on. R2 flagged that this contract had no unit-level guard (the
    /// negative controls all build stores directly via the builder).
    #[test]
    fn load_refuses_a_malformed_file_instead_of_degrading() {
        let _env = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join("malkuth-config-refuse-malformed");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        let path = dir.join("malkuth.toml");
        std::fs::write(&path, "this is not toml at all [[[").expect("write");
        let saved = std::env::var(CONFIG_ENV).ok();
        unsafe { std::env::set_var(CONFIG_ENV, &path) };
        let outcome = load();
        match saved {
            Some(v) => unsafe { std::env::set_var(CONFIG_ENV, v) },
            None => unsafe { std::env::remove_var(CONFIG_ENV) },
        }
        assert!(
            outcome.is_err(),
            "a malformed file must refuse the load — never degrade to defaults"
        );
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("malkuth-config-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    #[test]
    fn the_schema_validates() {
        schema()
            .validate()
            .expect("malkuth's declarations are legal");
    }

    #[test]
    fn a_file_supplies_the_two_hard_cut_keys() {
        let dir = scratch("file");
        let path = dir.join("malkuth.toml");
        std::fs::write(
            &path,
            "[gate]\njournal = \"/var/lib/malkuth/journal\"\n\n[lock]\ndir = \"/srv/locks\"\n",
        )
        .expect("write");
        let store = ConfigStore::builder()
            .schema(schema())
            .file(&path)
            .load()
            .expect("load");
        assert_eq!(
            store.plain(JOURNAL).as_deref(),
            Some("/var/lib/malkuth/journal")
        );
        assert_eq!(store.plain(LOCK_DIR).as_deref(), Some("/srv/locks"));
    }

    #[test]
    fn the_old_environment_names_no_longer_serve_the_hard_cut_keys() {
        // The negative control for the cut: these two variables used to be the
        // only way to configure the keys. MUT:journal-env-back-in-schema.
        let dir = scratch("hard-cut");
        let path = dir.join("malkuth.toml");
        std::fs::write(&path, "[gate]\n").expect("write");
        // SAFETY: test process, unique variable names, removed below.
        unsafe {
            std::env::set_var("MALKUTH_GATE_JOURNAL", "/tmp/should-be-ignored");
            std::env::set_var("MALKUTH_LOCK_DIR", "/tmp/should-be-ignored");
        }
        let store = ConfigStore::builder()
            .schema(schema())
            .file(&path)
            .load()
            .expect("load");
        assert!(
            store.plain(JOURNAL).is_none(),
            "MALKUTH_GATE_JOURNAL must not serve gate.journal any more"
        );
        assert!(
            store.plain(LOCK_DIR).is_none(),
            "MALKUTH_LOCK_DIR must not serve lock.dir any more"
        );
        unsafe {
            std::env::remove_var("MALKUTH_GATE_JOURNAL");
            std::env::remove_var("MALKUTH_LOCK_DIR");
        }
    }

    #[test]
    fn the_body_cap_keeps_its_environment_slot_on_purpose() {
        // MUT:maxbody-env-slot-dropped (removing `.env(..)` reds this).
        let _env = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = scratch("body-cap");
        let path = dir.join("malkuth.toml");
        std::fs::write(&path, "[gate]\n").expect("write");
        unsafe {
            std::env::set_var(MAX_BODY_ENV, "16777216");
        }
        let store = ConfigStore::builder()
            .schema(schema())
            .file(&path)
            .load()
            .expect("load");
        assert_eq!(store.plain(MAX_BODY).as_deref(), Some("16777216"));
        unsafe {
            std::env::remove_var(MAX_BODY_ENV);
        }
    }

    #[test]
    fn the_file_wins_over_the_body_cap_environment() {
        let _env = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = scratch("body-cap-file");
        let path = dir.join("malkuth.toml");
        std::fs::write(&path, "[proxy]\nmax_body_bytes = \"2097152\"\n").expect("write");
        unsafe {
            std::env::set_var(MAX_BODY_ENV, "16777216");
        }
        let store = ConfigStore::builder()
            .schema(schema())
            .file(&path)
            .load()
            .expect("load");
        assert_eq!(store.plain(MAX_BODY).as_deref(), Some("2097152"));
        unsafe {
            std::env::remove_var(MAX_BODY_ENV);
        }
    }

    #[test]
    fn an_undeclared_key_refuses_the_load() {
        let dir = scratch("unknown");
        let path = dir.join("malkuth.toml");
        std::fs::write(&path, "[gate]\njournl = \"/x\"\n").expect("write");
        assert!(
            ConfigStore::builder()
                .schema(schema())
                .file(&path)
                .load()
                .is_err()
        );
    }

    #[test]
    fn nothing_configured_means_no_override() {
        // Without an install the accessors report "not configured", which is
        // exactly the environment-less default the old reads produced.
        assert!(journal_path().is_none());
        assert!(lock_dir().is_none());
        assert!(max_body_bytes_raw().is_none());
    }
}

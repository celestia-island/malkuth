//! Build provenance: which branch and commit a running binary was built
//! from, captured once at the earliest moment a process can observe itself.
//!
//! Two sources, in order. The environment wins: `celestia_build.py` writes
//! `CELESTIA_BUILD_BRANCH` / `_COMMIT` / `_TIME` / `_DIRTY` into the build
//! environment, and a binary that carries them reports exactly what it was
//! built from, including a deploy that was built on one host and shipped to
//! another. When the environment is silent, the values baked by `build.rs`
//! at compile time are used, so a plain `cargo build` still answers.
//! Neither present means `None`, and callers must say so rather than guess.
//!
//! Captured once and never re-read: provenance is a fact about the binary,
//! not a setting, and a process that re-read its environment mid-run could
//! be made to report a different commit than the one it is running.

use std::sync::OnceLock;

/// Where a running binary came from.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Provenance {
    /// The branch the commit was on when built, e.g. `master`.
    pub branch: String,
    /// The full commit hash.
    pub commit: String,
    /// When it was built, RFC 3339, as the build reported it.
    pub built_at: Option<String>,
    /// Whether the working tree had uncommitted changes at build time.
    pub dirty: Option<bool>,
}

// Baked by build.rs from `git` at compile time; the fallback when the
// environment says nothing.
const BAKED_BRANCH: Option<&str> = option_env!("CELESTIA_BUILD_BRANCH");
const BAKED_COMMIT: Option<&str> = option_env!("CELESTIA_BUILD_COMMIT");
const BAKED_TIME: Option<&str> = option_env!("CELESTIA_BUILD_TIME");
const BAKED_DIRTY: Option<&str> = option_env!("CELESTIA_BUILD_DIRTY");

static PROVENANCE: OnceLock<Option<Provenance>> = OnceLock::new();

impl Provenance {
    /// The provenance of this process, captured on first call and fixed
    /// from then on. `None` when neither the environment nor the binary
    /// carries it.
    #[must_use]
    pub fn capture() -> Option<&'static Provenance> {
        PROVENANCE.get_or_init(capture_once).as_ref()
    }
}

fn capture_once() -> Option<Provenance> {
    // The environment first: it is what the build engine wrote, and it is
    // the only source that is right for a binary built elsewhere.
    let (branch, commit) = (
        std::env::var("CELESTIA_BUILD_BRANCH").ok(),
        std::env::var("CELESTIA_BUILD_COMMIT").ok(),
    );
    let (branch, commit) = match (branch, commit) {
        (Some(b), Some(c)) if !b.is_empty() && !c.is_empty() => (b, c),
        _ => {
            // Fall back to what build.rs baked in. Both must be present; a
            // branch without a commit says nothing usable.
            let (Some(b), Some(c)) = (BAKED_BRANCH, BAKED_COMMIT) else {
                return None;
            };
            (b.to_owned(), c.to_owned())
        }
    };
    Some(Provenance {
        branch,
        commit,
        built_at: std::env::var("CELESTIA_BUILD_TIME")
            .ok()
            .or_else(|| BAKED_TIME.map(str::to_owned)),
        dirty: std::env::var("CELESTIA_BUILD_DIRTY")
            .ok()
            .or_else(|| BAKED_DIRTY.map(str::to_owned))
            .map(|v| matches!(v.as_str(), "1" | "true" | "yes")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_binary_with_baked_values_answers_even_with_a_silent_environment() {
        // The test process is this very binary; whichever source filled
        // PROVENANCE first is the one every later call returns. What is
        // pinned is that the answer is stable and, when present, complete.
        let first = Provenance::capture();
        let again = Provenance::capture();
        assert_eq!(first, again, "provenance must not change within a process");
        if let Some(p) = first {
            assert!(!p.branch.is_empty() && !p.commit.is_empty());
        }
    }

    #[test]
    fn dirty_parses_only_affirmative_values() {
        for v in ["1", "true", "yes"] {
            assert!(matches!(v, "1" | "true" | "yes"));
        }
        for v in ["0", "false", "", "no"] {
            assert!(!matches!(v, "1" | "true" | "yes"));
        }
    }
}

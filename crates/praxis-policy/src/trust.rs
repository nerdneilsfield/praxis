//! Project decisions are keyed by the canonical root shared by its worktrees.
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TrustStatus {
    Trusted,
    Untrusted,
    Unset,
    /// Trusted before, but the project config changed since.
    Changed,
}

impl TrustStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Trusted => "trusted",
            Self::Untrusted => "untrusted",
            Self::Unset => "unset",
            Self::Changed => "changed",
        }
    }

    /// Adding an unset project has always trusted it. An inherited choice stays
    /// inherited unless the caller explicitly requests a project override.
    pub fn on_add(self, requested: Option<bool>) -> Option<bool> {
        requested.or_else(|| (self == Self::Unset).then_some(true))
    }

    pub fn is_trusted(self) -> bool {
        self == Self::Trusted
    }
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
pub struct WorkspacePolicy {
    pub trust_all: bool,
    projects: BTreeMap<PathBuf, TrustEntry>,
}

/// The decision for one project. `digest` is kept only so older `trust.toml`
/// files continue to deserialize cleanly.
#[derive(Deserialize, Serialize)]
struct TrustEntry {
    trusted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    digest: Option<String>,
}

impl WorkspacePolicy {
    pub fn status(&self, root: &Path) -> TrustStatus {
        match self.projects.get(root) {
            Some(entry) if !entry.trusted => TrustStatus::Untrusted,
            Some(_) => TrustStatus::Trusted,
            None if self.trust_all => TrustStatus::Trusted,
            None => TrustStatus::Unset,
        }
    }

    pub fn set(&mut self, root: PathBuf, trusted: bool) {
        self.projects.insert(
            root,
            TrustEntry {
                trusted,
                digest: None,
            },
        );
    }

    /// Only known roots are candidates for enumeration, even when trust is inherited.
    pub fn admitted(&self, known: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
        let mut roots: Vec<_> = self.projects.keys().cloned().collect();
        if self.trust_all {
            roots.extend(known);
        }
        roots.sort();
        roots.dedup();
        roots.retain(|root| self.status(root).is_trusted());
        roots
    }
}

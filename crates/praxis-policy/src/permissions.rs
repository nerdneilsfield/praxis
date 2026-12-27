//! Session capabilities, presets and remote channel operations.
use praxis_protocol::values::{Approval, ControlOp, SandboxMode};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// What a user of a remote channel may ask of the daemon.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Permission {
    Read,
    Message,
    Control,
    Decide,
}

/// A sandbox mode with its approval and optional session capability grants:
/// what a session can override. The four presets of `/permissions` are the pairs
/// users pick from.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize, schemars::JsonSchema)]
pub struct Permissions {
    #[serde(rename = "mode")]
    pub sandbox: SandboxMode,
    pub approval: Approval,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub writable_roots: Option<Vec<PathBuf>>,
}

impl Permissions {
    pub const PRESETS: [(&'static str, Self); 4] = [
        (
            "read-only",
            Self {
                sandbox: SandboxMode::ReadOnly,
                approval: Approval::OnRequest,
                network: None,
                gpu: None,
                writable_roots: None,
            },
        ),
        (
            "low",
            Self {
                sandbox: SandboxMode::WorkspaceWrite,
                approval: Approval::OnRequest,
                network: None,
                gpu: None,
                writable_roots: None,
            },
        ),
        (
            "auto",
            Self {
                sandbox: SandboxMode::WorkspaceWrite,
                approval: Approval::Auto,
                network: None,
                gpu: None,
                writable_roots: None,
            },
        ),
        (
            "full-access",
            Self {
                sandbox: SandboxMode::Off,
                approval: Approval::OnRequest,
                network: None,
                gpu: None,
                writable_roots: None,
            },
        ),
    ];

    /// The preset name, `read-only`, `low`, `auto` or `full-access`.
    /// With the sandbox off or read-only the approval does not matter: plan
    /// mode forces read-only with `never`, and that still reads as read-only.
    pub fn preset(&self) -> Option<&'static str> {
        Self::PRESETS
            .iter()
            .find(|(_, preset)| {
                preset.sandbox == self.sandbox
                    && (matches!(self.sandbox, SandboxMode::Off | SandboxMode::ReadOnly)
                        || preset.approval == self.approval)
            })
            .map(|(name, _)| *name)
    }

    pub fn parse(raw: &str) -> Result<Self> {
        Self::PRESETS
            .iter()
            .find(|(name, _)| *name == raw)
            .map(|(_, preset)| preset.clone())
            .ok_or_else(|| {
                format!("invalid permissions {raw:?}; expected read-only, low, auto or full-access")
                    .into()
            })
    }

    pub fn resolve(plan_read_only: bool, session: Option<&Self>, configured: &Self) -> Self {
        let network = session.and_then(|s| s.network).or(configured.network);
        let gpu = session.and_then(|s| s.gpu).or(configured.gpu);
        if plan_read_only {
            return Self {
                sandbox: SandboxMode::ReadOnly,
                approval: Approval::Never,
                network,
                gpu,
                writable_roots: Some(Vec::new()),
            };
        }
        match session {
            Some(over) => Self {
                sandbox: over.sandbox,
                approval: over.approval,
                network,
                gpu,
                writable_roots: over
                    .writable_roots
                    .clone()
                    .or_else(|| configured.writable_roots.clone()),
            },
            None => configured.clone(),
        }
    }

    pub fn normalize(&mut self) -> Result<()> {
        let Some(roots) = &mut self.writable_roots else {
            return Ok(());
        };
        let mut deduped = Vec::with_capacity(roots.len());
        for root in roots.iter() {
            let raw = root.to_str().ok_or("non UTF-8 writable_roots")?.trim();
            if raw.is_empty() {
                continue;
            }
            let expanded = shellexpand::full(raw)
                .map_err(|error| format!("writable_roots environment error: {error}"))?;
            let path = PathBuf::from(expanded.into_owned());
            if !path.is_absolute() {
                return Err(
                    format!("writable_roots path must be absolute: {}", path.display()).into(),
                );
            }
            if !deduped.contains(&path) {
                deduped.push(path);
            }
        }
        *roots = deduped;
        Ok(())
    }

    pub fn report(&self) -> String {
        let mut parts = vec![
            format!("permissions {}", self.sandbox.as_str()),
            self.approval.as_str().to_owned(),
        ];
        if self.network == Some(true) {
            parts.push("network".to_owned());
        }
        if self.gpu == Some(true) {
            parts.push("gpu".to_owned());
        }
        if let Some(roots) = &self.writable_roots
            && !roots.is_empty()
        {
            let joined = roots
                .iter()
                .map(|root| root.display().to_string())
                .collect::<Vec<_>>()
                .join(", ");
            parts.push(format!("writable {joined}"));
        }
        parts.join(" · ")
    }
}

impl From<Permissions> for ControlOp {
    fn from(permissions: Permissions) -> Self {
        Self::SetPermissions {
            sandbox: permissions.sandbox,
            approval: permissions.approval,
            network: permissions.network,
            gpu: permissions.gpu,
            writable_roots: permissions.writable_roots,
        }
    }
}

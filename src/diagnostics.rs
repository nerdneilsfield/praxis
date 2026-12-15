use crate::{
    Result,
    auth::{AuthStore, Status as AuthStatus},
    config::{Config, Execution, Options, ProjectTrust, SessionModel, TrustStatus},
};
use std::{
    env,
    process::{Command, Stdio},
};

#[derive(Clone, Copy, PartialEq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Ok,
    Warn,
    Fail,
}

#[derive(serde::Serialize)]
pub struct Check {
    pub name: &'static str,
    pub status: Status,
    pub detail: String,
}

pub struct Report {
    checks: Vec<Check>,
}

impl Report {
    fn add(&mut self, name: &'static str, status: Status, detail: impl Into<String>) {
        self.checks.push(Check {
            name,
            status,
            detail: detail.into(),
        });
    }

    fn found(&mut self, name: &'static str, found: bool, missing: Status, hint: &str) {
        let (status, detail) = if found {
            (Status::Ok, "available".to_owned())
        } else {
            (missing, format!("missing · {hint}"))
        };
        self.add(name, status, detail);
    }

    /// Whether a check failed. A warning does not count.
    pub fn failed(&self) -> bool {
        self.checks.iter().any(|check| check.status == Status::Fail)
    }

    pub fn text(&self) -> String {
        let mut lines = vec![format!("praxis doctor {}", env!("CARGO_PKG_VERSION"))];
        lines.extend(self.checks.iter().map(|check| {
            let status = match check.status {
                Status::Ok => "ok  ",
                Status::Warn => "warn",
                Status::Fail => "FAIL",
            };
            format!("{status} {}: {}", check.name, check.detail)
        }));
        lines.join("\n")
    }

    pub fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "version": env!("CARGO_PKG_VERSION"),
            "ok": !self.failed(),
            "checks": self.checks,
        })
    }
}

/// Check the setup of the workspace these options select. A configuration
/// that cannot be loaded is one failed check; the others still run.
pub fn run(opts: Options) -> Report {
    let mut report = Report { checks: Vec::new() };
    let state = crate::config::resolve_state_dir(opts.state_dir.as_deref());
    let trust = ProjectTrust::from_options(&opts);
    let shell = match Config::load(opts) {
        Ok(config) => {
            report.add(
                "config",
                Status::Ok,
                config.config_path.display().to_string(),
            );
            report.add(
                "workspace",
                Status::Ok,
                config.workspace.display().to_string(),
            );
            config_checks(&config, None, &mut report);
            config.execution.shell
        }
        Err(error) => {
            report.add("config", Status::Fail, error.to_string());
            if let Ok(trust) = &trust {
                report.add("workspace", Status::Ok, trust.root.display().to_string());
            }
            trust_check(&trust, &mut report);
            Execution::default().shell
        }
    };
    environment_checks(state, &shell, &mut report);
    report
}

/// The checks of a configuration that loaded, for a session if there is one.
pub fn report(config: &Config, session: Option<&str>) -> Report {
    let mut report = Report { checks: Vec::new() };
    report.add(
        "workspace",
        Status::Ok,
        config.workspace.display().to_string(),
    );
    report.add("session", Status::Ok, session.unwrap_or("none"));
    config_checks(config, session, &mut report);
    environment_checks(
        Ok(config.state_dir.clone()),
        &config.execution.shell,
        &mut report,
    );
    report
}

fn config_checks(config: &Config, session: Option<&str>, report: &mut Report) {
    let model = match selected_model(config, session) {
        Ok(model) => model,
        Err(error) => {
            report.add("model", Status::Fail, error.to_string());
            return;
        }
    };
    let configured = model_configured(config, &model);
    report.add(
        "model",
        if configured { Status::Ok } else { Status::Warn },
        if configured {
            format!("{} ({})", model_label(&model), model.api.as_str())
        } else {
            "not configured · select an available model or set model.name".to_owned()
        },
    );
    match credential_status(config, &model) {
        Ok(credential) => {
            let status = if credential.starts_with("missing") {
                Status::Warn
            } else {
                Status::Ok
            };
            report.add("credential", status, credential);
        }
        Err(error) => report.add("credential", Status::Fail, error.to_string()),
    }
    trust_check(
        &ProjectTrust::resolve(config.workspace.clone(), config.state_dir.clone()),
        report,
    );
}

fn trust_check(trust: &Result<ProjectTrust>, report: &mut Report) {
    match trust {
        Ok(trust) if trust.status == TrustStatus::Trusted => {
            report.add("trust", Status::Ok, trust.status.as_str());
        }
        Ok(trust) => report.add(
            "trust",
            Status::Warn,
            format!(
                "{} · run `praxis trust allow` from the workspace root",
                trust.status.as_str()
            ),
        ),
        Err(error) => report.add("trust", Status::Fail, error.to_string()),
    }
}

fn environment_checks(state: Result<std::path::PathBuf>, shell: &str, report: &mut Report) {
    match state.and_then(|state| crate::daemon::manage(&state, "status", None)) {
        Ok(daemon) => report.add("daemon", Status::Ok, daemon),
        Err(error) => report.add("daemon", Status::Fail, error.to_string()),
    }
    report.found(
        "shell",
        available(shell),
        Status::Fail,
        "set [execution].shell to an available shell",
    );
    report.found("git", available("git"), Status::Warn, "install Git");
    report.found("rg", available("rg"), Status::Warn, "install ripgrep");
}

fn selected_model(config: &Config, session: Option<&str>) -> Result<SessionModel> {
    let Some(session) = session else {
        return Ok(config.session().model);
    };
    crate::history::require_workspace(&config.workspace, &config.state_dir, session)?;
    Ok(crate::history::stored_config(&config.state_dir, session)?.model)
}

fn model_label(model: &SessionModel) -> String {
    [&model.key, &model.id]
        .into_iter()
        .find(|value| !value.is_empty())
        .or(model.name.as_ref())
        .cloned()
        .unwrap_or_else(|| "not configured".into())
}

fn credential_status(config: &Config, model: &SessionModel) -> Result<String> {
    if let Some(provider) = model.provider.as_deref() {
        let store = AuthStore::new(&config.config_path);
        if matches!(store.status(provider)?, AuthStatus::LoggedIn { .. }) {
            return Ok("present (auth.json)".into());
        }
        if env_key_present(&model.api_key_env) {
            return Ok(format!("present (env {})", model.api_key_env));
        }
        if config.model_catalog.has_api_key(provider) {
            return Ok("configured (models.json, not evaluated)".into());
        }
        if crate::auth::builtin_provider(provider).is_some() || model.api_key_env_explicit {
            return Ok(if model.api_key_env.is_empty() {
                format!("missing (run `praxis auth login {provider}`)")
            } else {
                format!(
                    "missing (run `praxis auth login {provider}` or set {})",
                    model.api_key_env
                )
            });
        }
        return Ok(format!("optional (env {} is unset)", model.api_key_env));
    }
    if env_key_present(&model.api_key_env) {
        return Ok(format!("present (env {})", model.api_key_env));
    }
    if model.api_key_env_explicit {
        Ok(format!("missing (set {})", model.api_key_env))
    } else if model.api_key_env.is_empty() {
        Ok("not required".into())
    } else {
        Ok(format!("optional (env {} is unset)", model.api_key_env))
    }
}

fn env_key_present(name: &str) -> bool {
    !name.is_empty() && env::var(name).is_ok_and(|value| !value.is_empty())
}

fn model_configured(config: &Config, model: &SessionModel) -> bool {
    let named = !model.key.is_empty() || !model.id.is_empty();

    let catalogued = model
        .provider
        .as_ref()
        .is_none_or(|_| config.model_spec(&model.key).is_ok());
    named && catalogued
}

fn available(program: &str) -> bool {
    Command::new(program)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

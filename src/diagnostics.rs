use crate::{
    Result,
    auth::{AuthStore, Status as AuthStatus},
    config::{Config, ProjectTrust, SessionModel, TrustStatus},
};
use std::{
    env,
    process::{Command, Stdio},
};

pub fn report(config: &Config, session: Option<&str>, doctor: bool) -> Result<String> {
    let model = selected_model(config, session)?;
    let credential = credential_status(config, &model)?;
    let daemon = crate::daemon::manage(&config.state_dir, "status")?;
    let label = if doctor { "praxis doctor" } else { "praxis" };
    let mut lines = vec![
        format!("{label} {}", env!("CARGO_PKG_VERSION")),
        format!("workspace: {}", config.workspace.display()),
        format!("session: {}", session.unwrap_or("none")),
        format!("model: {} ({})", model_label(&model), model.api.as_str()),
        format!("credential: {credential}"),
        format!("daemon: {daemon}"),
    ];
    if !doctor {
        return Ok(lines.join("\n"));
    }
    let model_ok = model_configured(config, &model);
    let shell_ok = available(&config.execution.shell);
    let git_ok = available("git");
    let rg_ok = available("rg");
    lines.extend([
        format!("model config: {}", check(model_ok)),
        format!("shell: {}", check(shell_ok)),
        format!("git: {}", check(git_ok)),
        format!("rg: {}", check(rg_ok)),
    ]);
    let mut suggestions = Vec::new();
    if !model_ok {
        suggestions.push("select an available model or set model.name");
    }
    if !shell_ok {
        suggestions.push("set [execution].shell to an available shell");
    }
    if !git_ok {
        suggestions.push("install Git");
    }
    if !rg_ok {
        suggestions.push("install ripgrep");
    }
    match ProjectTrust::resolve(config.workspace.clone(), config.state_dir.clone()) {
        Ok(trust) => {
            lines.push(format!("trust: {}", trust.status.as_str()));
            if trust.status != TrustStatus::Trusted {
                suggestions.push("run `praxis trust` from the workspace root");
            }
        }
        Err(error) => {
            lines.push(format!("trust: error ({error})"));
            suggestions.push("repair projects.toml in the state directory");
        }
    }
    if !suggestions.is_empty() {
        lines.push("next:".into());
        lines.extend(
            suggestions
                .iter()
                .map(|suggestion| format!("- {suggestion}")),
        );
    }
    Ok(lines.join("\n"))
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
            return Ok(format!(
                "missing (run `praxis login {provider}` or set {})",
                model.api_key_env
            ));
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

fn check(ok: bool) -> &'static str {
    if ok { "ok" } else { "missing" }
}

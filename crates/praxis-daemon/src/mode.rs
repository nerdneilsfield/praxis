//! The operating mode of a session: build or plan.

pub use praxis_protocol::values::Mode;

/// The permission presets: name, Chinese name and what the preset allows.
/// The network follows the configuration in every preset.
pub const PERMISSION_PRESETS: [(&str, &str, &str); 4] = [
    (
        "read-only",
        "只读",
        "只能写临时目录 · 网络按配置 · 越权需确认",
    ),
    (
        "low",
        "低权限模式",
        "可写工作区与临时目录 · 网络按配置 · 越权需确认",
    ),
    ("auto", "自动", "需要在沙箱外运行时自动放行"),
    ("full-access", "完全访问", "不隔离，可写任意位置 · 不询问"),
];

const KEEP: &str = "批准并执行";
const COMPACT: &str = "压缩上下文后执行";
const FRESH: &str = "仅带计划执行";
pub enum PlanContext {
    Keep,
    Compact,
    Fresh,
}

pub fn plan_context(choice: &str) -> Option<PlanContext> {
    match choice {
        KEEP => Some(PlanContext::Keep),
        COMPACT => Some(PlanContext::Compact),
        FRESH => Some(PlanContext::Fresh),
        _ => None,
    }
}

/// The rules appended as a note at the end of each request in plan mode.
#[cfg(feature = "local")]
pub(crate) const PLAN_RULES: &str = "Plan mode is active. Investigate read-only: do not modify files or run commands that write. Write the implementation steps with `await praxis.todo.set(...)`, then call `await praxis.plan.propose(summary)` with a self-contained plan including user constraints and the smallest check needed to establish success. The user can choose to execute with only this plan. Do not start implementing until the user approves.";

#[cfg(feature = "local")]
pub(crate) mod plan {
    use crate::{Result, config::Permissions, history::History, mode::Mode};
    use serde_json::{Value, json};

    use super::{COMPACT, FRESH, KEEP, PERMISSION_PRESETS, PlanContext, plan_context};
    const INHERIT: &str = "沿用会话权限";

    pub(crate) struct Execution {
        pub context: PlanContext,
        pub plan: String,
    }

    pub(crate) fn questions(summary: &str, build: &Permissions) -> Value {
        let preset = build.preset();
        let current = PERMISSION_PRESETS
            .iter()
            .find(|(name, _, _)| Some(*name) == preset)
            .map(|(_, label, _)| (*label).to_owned())
            .unwrap_or_else(|| format!("{} · {}", build.sandbox.as_str(), build.approval.as_str()));
        let mut options =
            vec![json!({"label": INHERIT, "description": format!("当前为{current}")})];
        options
            .extend(PERMISSION_PRESETS.map(
                |(_, label, description)| json!({"label": label, "description": description}),
            ));
        json!([{
            "id": "plan_execution",
            "header": "计划审批", "question": summary,
            "options": [
                {"label": KEEP, "executes_plan": true, "description": "保留当前上下文，立即执行"},
                {"label": COMPACT, "executes_plan": true, "description": "先总结调研，再按计划原文执行"},
                {"label": FRESH, "executes_plan": true, "description": "跳过历史对话，保留计划和置顶消息"},
                {"label": "继续修改", "description": "留在 plan 模式继续修改计划"},
                {"label": "留在 plan", "description": "不开始执行"}
            ], "multi": false
        }, {
            "id": "plan_permissions",
            "header": "执行权限",
            "question": "批准后对本会话生效。未选则沿用原权限。",
            "options": options, "multi": false
        }])
    }

    // Validate before resolving the decision so an invalid answer can be corrected.
    pub(crate) fn validate(
        answers: &Value,
        can_control: bool,
    ) -> std::result::Result<(), crate::daemon::OpError> {
        use crate::{daemon::OpError, rpc::types::RpcErrorCode};
        let invalid = |message| OpError::new(RpcErrorCode::Invalid, message);
        let first = &answers[0];
        let choice = first["choices"][0].as_str().unwrap_or_default();
        if first["choices"]
            .as_array()
            .is_some_and(|list| list.len() > 1)
        {
            return Err(invalid("请选择一项计划操作"));
        }
        if matches!(choice, "继续修改" | "留在 plan")
            || (choice.is_empty() && first["text"].as_str().is_some_and(|s| !s.trim().is_empty()))
        {
            return Ok(());
        }
        if plan_context(choice).is_none() {
            return Err(invalid("请选择如何处理计划或填写修改意见"));
        }
        let second = &answers[1];
        if second["choices"]
            .as_array()
            .is_some_and(|list| list.len() > 1)
            || second["text"]
                .as_str()
                .is_some_and(|s| !s.trim().is_empty())
        {
            return Err(invalid("请选择一项执行权限"));
        }
        if let Some(label) = second["choices"][0]
            .as_str()
            .filter(|label| *label != INHERIT)
        {
            if !PERMISSION_PRESETS.iter().any(|(_, name, _)| *name == label) {
                return Err(invalid("未知的执行权限"));
            }
            if !can_control {
                return Err(OpError::new(
                    RpcErrorCode::Denied,
                    "changing plan execution permissions requires control",
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn resolve(
        history: &mut History,
        mut plan: String,
        answers: Value,
    ) -> Result<Value> {
        let first = &answers[0];
        let choice = first["choices"][0].as_str().unwrap_or_default();
        let Some(context) = plan_context(choice) else {
            return Ok(json!({"choice": choice, "text": first["text"]}));
        };
        if history.mode()? != Mode::Plan {
            return Err("plan mode has already ended".into());
        }
        let turn = history.turn_id().to_owned();
        if let Some((preset, _, _)) = PERMISSION_PRESETS
            .iter()
            .find(|(_, label, _)| answers[1]["choices"][0] == *label)
        {
            let mut permissions = history.permissions()?.unwrap_or_default();
            let selected = Permissions::parse(preset)?;
            permissions.sandbox = selected.sandbox;
            permissions.approval = selected.approval;
            history.set_permissions(&turn, permissions)?;
        }
        history.set_mode(&turn, Mode::Build)?;
        if let Some(text) = first["text"].as_str().filter(|s| !s.trim().is_empty()) {
            plan.push_str("\n\nUser feedback on approval:\n");
            plan.push_str(text);
        }
        history.knowledge.approved_plan = Some(Execution { context, plan });
        Ok(json!("已批准，开始执行"))
    }
}

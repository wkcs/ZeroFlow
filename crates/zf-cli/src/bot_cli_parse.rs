use super::*;

pub(super) fn parse_workflow_mode(s: &str) -> Result<BotWorkflowBindingMode> {
    match s.trim().to_ascii_lowercase().as_str() {
        "trigger" => Ok(BotWorkflowBindingMode::Trigger),
        "supervisor" => Ok(BotWorkflowBindingMode::Supervisor),
        "optimizer" => Ok(BotWorkflowBindingMode::Optimizer),
        other => Err(anyhow!("未知工作流绑定模式 `{other}`（可选 trigger / supervisor / optimizer）")),
    }
}

pub(super) fn parse_dm_policy(s: &str) -> Result<DmPolicy> {
    match s.trim().to_ascii_lowercase().as_str() {
        "pairing" => Ok(DmPolicy::Pairing),
        "allowlist" => Ok(DmPolicy::Allowlist),
        "open" => Ok(DmPolicy::Open),
        "disabled" => Ok(DmPolicy::Disabled),
        other => Err(anyhow!("未知私聊策略 `{other}`（可选 pairing / allowlist / open / disabled）")),
    }
}

pub(super) fn parse_group_policy(s: &str) -> Result<GroupAccessPolicy> {
    match s.trim().to_ascii_lowercase().as_str() {
        "allowlist" => Ok(GroupAccessPolicy::Allowlist),
        "open" => Ok(GroupAccessPolicy::Open),
        "disabled" => Ok(GroupAccessPolicy::Disabled),
        other => Err(anyhow!("未知群聊策略 `{other}`（可选 allowlist / open / disabled）")),
    }
}

pub(super) fn parse_priority(s: &str) -> Result<ActionPriority> {
    match s.trim().to_ascii_lowercase().as_str() {
        "p0" => Ok(ActionPriority::P0),
        "p1" => Ok(ActionPriority::P1),
        "p2" => Ok(ActionPriority::P2),
        "p3" => Ok(ActionPriority::P3),
        other => Err(anyhow!("未知优先级 `{other}`（可选 p0 / p1 / p2 / p3）")),
    }
}

pub(super) fn parse_action_status(s: &str) -> Result<ActionItemStatus> {
    match s.trim().to_ascii_lowercase().as_str() {
        "open" => Ok(ActionItemStatus::Open),
        "in_progress" => Ok(ActionItemStatus::InProgress),
        "waiting_human" => Ok(ActionItemStatus::WaitingHuman),
        "waiting_external" => Ok(ActionItemStatus::WaitingExternal),
        "done" => Ok(ActionItemStatus::Done),
        "cancelled" => Ok(ActionItemStatus::Cancelled),
        other => Err(anyhow!(
            "未知行动项状态 `{other}`（可选 open / in_progress / waiting_human / waiting_external / done / cancelled）"
        )),
    }
}

pub(super) fn parse_interval_opt(raw: &str) -> Result<(Option<bool>, Option<u64>)> {
    let t = raw.trim().to_ascii_lowercase();
    if matches!(t.as_str(), "off" | "false" | "disabled" | "0") {
        return Ok((Some(false), None));
    }
    let secs = if let Some(m) = t.strip_suffix('m') {
        m.parse::<u64>()
            .map_err(|_| anyhow!("无效时间间隔 `{raw}`"))?
            * 60
    } else if let Some(h) = t.strip_suffix('h') {
        h.parse::<u64>()
            .map_err(|_| anyhow!("无效时间间隔 `{raw}`"))?
            * 3600
    } else if let Some(s) = t.strip_suffix('s') {
        s.parse::<u64>()
            .map_err(|_| anyhow!("无效时间间隔 `{raw}`"))?
    } else {
        t.parse::<u64>()
            .map_err(|_| anyhow!("无效时间间隔 `{raw}`"))?
    };
    Ok((Some(true), Some(secs)))
}

pub(super) fn parse_owner(owner: &str) -> (String, String) {
    if let Some((kind, r)) = owner.split_once(':') {
        let k = if kind == "bot" { "bot" } else { "human" };
        (k.to_string(), r.trim().to_string())
    } else {
        ("human".to_string(), owner.trim().to_string())
    }
}


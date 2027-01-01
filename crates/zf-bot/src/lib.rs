//! ZeroFlow v8.0 可组合 Bot 助手底座（`crates/zf-bot`）。
//!
//! 遵循「提供能力，不定义 Bot（Capabilities, Not Personas）」原则：
//! - `memory`：透明文件化 `One-Memory-Per-Bot` 记忆与路径防越界校验；
//! - `policy`：`BotPolicyGuard` 四级确定性权限护栏（L3 硬禁止静默放行）与审计落库；
//! - `registry`：`BotManager` 磁盘真相管理、CRUD、绑定关系与 ActionItem 代理；
//! - `executor`：完全复用 `zeroflow:runtime@2.0.0` BYOS 插件的推理与 Heartbeat 自检执行器。

pub mod channel;
pub mod event_triggers;
pub mod executor;
pub mod memory;
pub mod policy;
pub mod registry;
pub mod room;
pub mod scheduler;
pub mod secrets;

pub use channel::{
    build_approval_feishu_card, build_approval_resolved_card, parse_approval_card_action,
    should_handle_group_message, ApprovalSubmitCallback, ChannelEventEmitter, ChannelGateway,
    ChannelPluginInfo, ChannelRegionOption, ParsedCardApprovalAction, UpsertChannelAccountInput,
};
pub use event_triggers::{
    event_name_matches, should_fire_with_cooldown, EventTriggerDispatcher,
};
pub use room::{
    format_room_bot_member_id, is_remote_bot_member_id, parse_room_bot_member_id,
    select_target_bots, CreateRoomInput, RemoteBotInvoker, RoomDelegateResult, RoomDetailView,
    RoomManager, RoomSendResult,
};
pub use scheduler::{cron_matches, is_in_quiet_hours, BotScheduler};
pub use secrets::{SecretVault, VAULT_SECRET_PREFIX};

pub use executor::{
    append_remote_host_context, build_bot_exec_env, resolve_and_authorize_target_host,
    resolve_runtime_candidate, resolve_zf_cli_binary, run_bot_turn, run_bot_turn_with_delta,
    run_heartbeat, BotDeltaCallback, BotTurnRequest, BotTurnResponse, BotUsageCallback,
    BotUsageEvent, HeartbeatRunResult,
};
pub use memory::{
    append_daily_log, assemble_system_prompt, init_bot_home_files, list_memory_files,
    read_memory_file, validate_memory_rel_path, write_memory_file, CORE_MEMORY_FILES,
};
pub use policy::{default_risk_level, BotPolicyGuard, PolicyCheckResult};
pub use registry::{
    BotDetailView, BotManager, CreateActionItemInput, CreateBotInput, UpdateBotModeInput,
};

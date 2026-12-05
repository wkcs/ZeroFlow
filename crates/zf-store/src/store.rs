//! SQLite WAL 存储访问封装与投影查询。

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use zf_contracts::agent::{AgentHookConfig, ToolsPolicy};
use zf_contracts::model::{
    ApprovalKind, ApprovalPayload, ApprovalStatus, ApprovalVerdict, ArtifactType,
    ArtifactVersionMeta, CommentSeverity, DiffSide, FlowEvent, InlineComment, InlineCommentThread,
    ThreadStatus,
};

use crate::render::{render_readme, render_resume};
use crate::schema::INIT_SQL;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("SQLite 错误: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("序列化错误: {0}")]
    Serde(#[from] serde_json::Error),
    #[error("记录不存在: {0}")]
    NotFound(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceRecord {
    pub id: String,
    pub name: String,
    pub root_path: String,
    pub default_runtime: String,
    #[serde(default)]
    pub default_model: Option<String>,
    #[serde(default)]
    pub default_reasoning_effort: Option<String>,
    pub max_concurrency: u32,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default = "default_workspace_mcps")]
    pub mcps: Vec<String>,
    #[serde(default)]
    pub hooks: Vec<String>,
    #[serde(default = "default_workspace_cli")]
    pub cli_tools: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    pub created_at: String,
}

fn default_workspace_mcps() -> Vec<String> {
    vec!["zeroflow-core".to_string()]
}

fn default_workspace_cli() -> Vec<String> {
    vec!["zf".to_string()]
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeConfigRecord {
    pub runtime_id: String,
    pub display_name: String,
    pub adapter_id: String,
    pub enabled: bool,
    pub binary_path: Option<String>,
    pub default_model: Option<String>,
    pub default_reasoning_effort: Option<String>,
    pub env: BTreeMap<String, String>,
    pub extra_args: Vec<String>,
    pub last_scanned_at: Option<String>,
    pub cached_scan_json: Option<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentProfileRecord {
    pub id: String,
    pub name: String,
    pub description: String,
    pub role_kind: String,
    pub source: String,
    pub runtime_id: Option<String>,
    pub model_id: Option<String>,
    pub reasoning_effort: Option<String>,
    pub skills: Vec<String>,
    pub mcps: Vec<String>,
    pub hooks: Vec<AgentHookConfig>,
    pub cli_tools: Vec<String>,
    pub tools_policy: ToolsPolicy,
    pub env: BTreeMap<String, String>,
    pub system_prompt: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SharedSkillRecord {
    pub id: String,
    pub name: String,
    pub description: String,
    pub source: String,
    pub source_path: Option<String>,
    pub content_md: String,
    pub tags: Vec<String>,
    pub enabled: bool,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SharedMcpRecord {
    pub id: String,
    pub name: String,
    pub description: String,
    pub transport: String,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub url: Option<String>,
    pub headers: BTreeMap<String, String>,
    pub env: BTreeMap<String, String>,
    pub source: String,
    pub enabled: bool,
    pub tags: Vec<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FlowRecord {
    pub flow_id: String,
    pub workspace_id: String,
    pub workflow_id: String,
    pub workflow_name: String,
    pub workflow_version: String,
    pub status: String,
    pub workflow_yaml: String,
    pub inputs_json: String,
    pub orchestrator_session_id: Option<String>,
    pub active_node_key: Option<String>,
    pub total_reworks: u32,
    pub total_human_turns: u32,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeRecord {
    pub flow_id: String,
    pub node_key: String,
    pub parent_node_key: Option<String>,
    pub node_id: String,
    pub title: String,
    pub dir_rel_path: String,
    pub mode: String,
    pub status: String,
    pub depends_on: Vec<String>,
    pub agent_id: Option<String>,
    pub runtime_id: Option<String>,
    pub model_id: Option<String>,
    pub attempts: u32,
    pub rework_count: u32,
    pub human_turns: u32,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StepRecord {
    pub flow_id: String,
    pub node_key: String,
    pub step_key: String,
    pub step_id: String,
    pub title: String,
    pub dir_rel_path: String,
    pub status: String,
    pub depends_on: Vec<String>,
    pub agent_id: Option<String>,
    pub runtime_id: Option<String>,
    pub model_id: Option<String>,
    pub resume_session_id: Option<String>,
    pub attempts: u32,
    pub rework_count: u32,
    pub human_turns: u32,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtifactVersionRecord {
    pub flow_id: String,
    pub artifact_key: String,
    pub version: u32,
    pub node_key: String,
    pub step_key: Option<String>,
    pub name: String,
    pub artifact_type: ArtifactType,
    pub relative_path: String,
    pub blake3: String,
    pub size_bytes: u64,
    pub mime: String,
    pub git_checkpoint_ref: Option<String>,
    pub changed_files: Vec<String>,
    pub registered_by: String,
    pub metadata: BTreeMap<String, serde_json::Value>,
    pub created_at: String,
}

impl From<&ArtifactVersionRecord> for ArtifactVersionMeta {
    fn from(r: &ArtifactVersionRecord) -> Self {
        Self {
            artifact_key: r.artifact_key.clone(),
            version: r.version,
            artifact_type: r.artifact_type,
            relative_path: r.relative_path.clone(),
            blake3: r.blake3.clone(),
            size_bytes: r.size_bytes,
            mime: r.mime.clone(),
            git_checkpoint_ref: r.git_checkpoint_ref.clone(),
            changed_files: r.changed_files.clone(),
            registered_by: r.registered_by.clone(),
            created_at: DateTime::parse_from_rfc3339(&r.created_at)
                .map(|dt| dt.with_timezone(&Utc))
                .unwrap_or_else(|_| Utc::now()),
            metadata: r.metadata.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovalRecord {
    pub approval_id: String,
    pub flow_id: String,
    pub node_key: String,
    pub step_key: Option<String>,
    pub kind: ApprovalKind,
    pub status: ApprovalStatus,
    pub payload: ApprovalPayload,
    pub verdict: Option<ApprovalVerdict>,
    pub resume_session_id: Option<String>,
    pub created_at: String,
    pub resolved_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrchestratorNoteRecord {
    pub id: i64,
    pub flow_id: String,
    pub note: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscriptItemRecord {
    pub id: i64,
    pub flow_id: String,
    pub channel: String,
    pub node_key: Option<String>,
    pub step_key: Option<String>,
    pub attempt: u32,
    pub role: String,
    pub runtime_id: Option<String>,
    pub model_id: Option<String>,
    pub content: String,
    pub metadata_json: String,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub struct NewTranscriptItem<'a> {
    pub flow_id: &'a str,
    pub channel: &'a str,
    pub node_key: Option<&'a str>,
    pub step_key: Option<&'a str>,
    pub attempt: u32,
    pub role: &'a str,
    pub runtime_id: Option<&'a str>,
    pub model_id: Option<&'a str>,
    pub content: &'a str,
    pub metadata: serde_json::Value,
}

#[derive(Clone)]
pub struct Store {
    conn: Arc<Mutex<Connection>>,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let conn = Connection::open(path)?;
        conn.execute_batch(INIT_SQL)?;
        ensure_workspace_columns(&conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    pub fn open_in_memory() -> Result<Self, StoreError> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(INIT_SQL)?;
        ensure_workspace_columns(&conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    pub fn upsert_workspace(&self, ws: &WorkspaceRecord) -> Result<(), StoreError> {
        let skills_json = serde_json::to_string(&ws.skills)?;
        let mcps_json = serde_json::to_string(&ws.mcps)?;
        let hooks_json = serde_json::to_string(&ws.hooks)?;
        let cli_json = serde_json::to_string(&ws.cli_tools)?;
        let env_json = serde_json::to_string(&ws.env)?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO workspaces (id, name, root_path, default_runtime, default_model, default_reasoning_effort, max_concurrency, skills_json, mcps_json, hooks_json, cli_tools_json, env_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
             ON CONFLICT(id) DO UPDATE SET name = excluded.name, root_path = excluded.root_path,
               default_runtime = excluded.default_runtime,
               default_model = excluded.default_model,
               default_reasoning_effort = excluded.default_reasoning_effort,
               max_concurrency = excluded.max_concurrency,
               skills_json = excluded.skills_json,
               mcps_json = excluded.mcps_json,
               hooks_json = excluded.hooks_json,
               cli_tools_json = excluded.cli_tools_json,
               env_json = excluded.env_json",
            params![
                ws.id,
                ws.name,
                ws.root_path,
                ws.default_runtime,
                ws.default_model,
                ws.default_reasoning_effort,
                ws.max_concurrency,
                skills_json,
                mcps_json,
                hooks_json,
                cli_json,
                env_json,
                ws.created_at
            ],
        )?;
        Ok(())
    }

    pub fn get_workspace(&self, id: &str) -> Result<Option<WorkspaceRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let row_opt = conn
            .query_row(
                "SELECT id, name, root_path, default_runtime, default_model, default_reasoning_effort, max_concurrency, skills_json, mcps_json, hooks_json, cli_tools_json, env_json, created_at FROM workspaces WHERE id = ?1",
                params![id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, Option<String>>(4)?,
                        row.get::<_, Option<String>>(5)?,
                        row.get::<_, u32>(6)?,
                        row.get::<_, String>(7)?,
                        row.get::<_, String>(8)?,
                        row.get::<_, String>(9)?,
                        row.get::<_, String>(10)?,
                        row.get::<_, String>(11)?,
                        row.get::<_, String>(12)?,
                    ))
                },
            )
            .optional()?;
        let Some((
            id,
            name,
            root_path,
            default_runtime,
            default_model,
            default_reasoning_effort,
            max_concurrency,
            skills_json,
            mcps_json,
            hooks_json,
            cli_json,
            env_json,
            created_at,
        )) = row_opt
        else {
            return Ok(None);
        };
        Ok(Some(WorkspaceRecord {
            id,
            name,
            root_path,
            default_runtime,
            default_model,
            default_reasoning_effort,
            max_concurrency,
            skills: serde_json::from_str(&skills_json)?,
            mcps: serde_json::from_str(&mcps_json)?,
            hooks: serde_json::from_str(&hooks_json)?,
            cli_tools: serde_json::from_str(&cli_json)?,
            env: serde_json::from_str(&env_json)?,
            created_at,
        }))
    }

    pub fn list_workspaces(&self) -> Result<Vec<WorkspaceRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, name, root_path, default_runtime, default_model, default_reasoning_effort, max_concurrency, skills_json, mcps_json, hooks_json, cli_tools_json, env_json, created_at FROM workspaces ORDER BY created_at DESC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, u32>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, String>(8)?,
                row.get::<_, String>(9)?,
                row.get::<_, String>(10)?,
                row.get::<_, String>(11)?,
                row.get::<_, String>(12)?,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let (
                id,
                name,
                root_path,
                default_runtime,
                default_model,
                default_reasoning_effort,
                max_concurrency,
                skills_json,
                mcps_json,
                hooks_json,
                cli_json,
                env_json,
                created_at,
            ) = r?;
            out.push(WorkspaceRecord {
                id,
                name,
                root_path,
                default_runtime,
                default_model,
                default_reasoning_effort,
                max_concurrency,
                skills: serde_json::from_str(&skills_json)?,
                mcps: serde_json::from_str(&mcps_json)?,
                hooks: serde_json::from_str(&hooks_json)?,
                cli_tools: serde_json::from_str(&cli_json)?,
                env: serde_json::from_str(&env_json)?,
                created_at,
            });
        }
        Ok(out)
    }

    // ---- Runtime Configs CRUD ----

    pub fn upsert_runtime_config(&self, cfg: &RuntimeConfigRecord) -> Result<(), StoreError> {
        let env_json = serde_json::to_string(&cfg.env)?;
        let args_json = serde_json::to_string(&cfg.extra_args)?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO runtime_configs (runtime_id, display_name, adapter_id, enabled, binary_path, default_model, default_reasoning_effort, env_json, extra_args_json, last_scanned_at, cached_scan_json, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
             ON CONFLICT(runtime_id) DO UPDATE SET
               display_name = excluded.display_name,
               adapter_id = excluded.adapter_id,
               enabled = excluded.enabled,
               binary_path = excluded.binary_path,
               default_model = excluded.default_model,
               default_reasoning_effort = excluded.default_reasoning_effort,
               env_json = excluded.env_json,
               extra_args_json = excluded.extra_args_json,
               last_scanned_at = excluded.last_scanned_at,
               cached_scan_json = excluded.cached_scan_json,
               updated_at = excluded.updated_at",
            params![
                cfg.runtime_id,
                cfg.display_name,
                cfg.adapter_id,
                if cfg.enabled { 1i64 } else { 0i64 },
                cfg.binary_path,
                cfg.default_model,
                cfg.default_reasoning_effort,
                env_json,
                args_json,
                cfg.last_scanned_at,
                cfg.cached_scan_json,
                cfg.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_runtime_config(&self, runtime_id: &str) -> Result<Option<RuntimeConfigRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let row_opt = conn
            .query_row(
                "SELECT runtime_id, display_name, adapter_id, enabled, binary_path, default_model, default_reasoning_effort, env_json, extra_args_json, last_scanned_at, cached_scan_json, updated_at
                 FROM runtime_configs WHERE runtime_id = ?1",
                params![runtime_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, i64>(3)?,
                        row.get::<_, Option<String>>(4)?,
                        row.get::<_, Option<String>>(5)?,
                        row.get::<_, Option<String>>(6)?,
                        row.get::<_, String>(7)?,
                        row.get::<_, String>(8)?,
                        row.get::<_, Option<String>>(9)?,
                        row.get::<_, Option<String>>(10)?,
                        row.get::<_, String>(11)?,
                    ))
                },
            )
            .optional()?;
        let Some((
            runtime_id,
            display_name,
            adapter_id,
            enabled,
            binary_path,
            default_model,
            default_reasoning_effort,
            env_json,
            args_json,
            last_scanned_at,
            cached_scan_json,
            updated_at,
        )) = row_opt
        else {
            return Ok(None);
        };
        Ok(Some(RuntimeConfigRecord {
            runtime_id,
            display_name,
            adapter_id,
            enabled: enabled != 0,
            binary_path,
            default_model,
            default_reasoning_effort,
            env: serde_json::from_str(&env_json)?,
            extra_args: serde_json::from_str(&args_json)?,
            last_scanned_at,
            cached_scan_json,
            updated_at,
        }))
    }

    pub fn list_runtime_configs(&self) -> Result<Vec<RuntimeConfigRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT runtime_id, display_name, adapter_id, enabled, binary_path, default_model, default_reasoning_effort, env_json, extra_args_json, last_scanned_at, cached_scan_json, updated_at
             FROM runtime_configs ORDER BY runtime_id ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, String>(8)?,
                row.get::<_, Option<String>>(9)?,
                row.get::<_, Option<String>>(10)?,
                row.get::<_, String>(11)?,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let (
                runtime_id,
                display_name,
                adapter_id,
                enabled,
                binary_path,
                default_model,
                default_reasoning_effort,
                env_json,
                args_json,
                last_scanned_at,
                cached_scan_json,
                updated_at,
            ) = r?;
            out.push(RuntimeConfigRecord {
                runtime_id,
                display_name,
                adapter_id,
                enabled: enabled != 0,
                binary_path,
                default_model,
                default_reasoning_effort,
                env: serde_json::from_str(&env_json)?,
                extra_args: serde_json::from_str(&args_json)?,
                last_scanned_at,
                cached_scan_json,
                updated_at,
            });
        }
        Ok(out)
    }

    // ---- Agents CRUD ----

    pub fn upsert_agent(&self, agent: &AgentProfileRecord) -> Result<(), StoreError> {
        let skills_json = serde_json::to_string(&agent.skills)?;
        let mcps_json = serde_json::to_string(&agent.mcps)?;
        let hooks_json = serde_json::to_string(&agent.hooks)?;
        let cli_json = serde_json::to_string(&agent.cli_tools)?;
        let policy_json = serde_json::to_string(&agent.tools_policy)?;
        let env_json = serde_json::to_string(&agent.env)?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO agents (id, name, description, role_kind, source, runtime_id, model_id, reasoning_effort, skills_json, mcps_json, hooks_json, cli_tools_json, tools_policy_json, env_json, system_prompt, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)
             ON CONFLICT(id) DO UPDATE SET
               name = excluded.name,
               description = excluded.description,
               role_kind = excluded.role_kind,
               source = excluded.source,
               runtime_id = excluded.runtime_id,
               model_id = excluded.model_id,
               reasoning_effort = excluded.reasoning_effort,
               skills_json = excluded.skills_json,
               mcps_json = excluded.mcps_json,
               hooks_json = excluded.hooks_json,
               cli_tools_json = excluded.cli_tools_json,
               tools_policy_json = excluded.tools_policy_json,
               env_json = excluded.env_json,
               system_prompt = excluded.system_prompt,
               updated_at = excluded.updated_at",
            params![
                agent.id,
                agent.name,
                agent.description,
                agent.role_kind,
                agent.source,
                agent.runtime_id,
                agent.model_id,
                agent.reasoning_effort,
                skills_json,
                mcps_json,
                hooks_json,
                cli_json,
                policy_json,
                env_json,
                agent.system_prompt,
                agent.created_at,
                agent.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_agent(&self, id: &str) -> Result<Option<AgentProfileRecord>, StoreError> {
        let norm = zf_contracts::agent::normalize_agent_id(id);
        let conn = self.conn.lock().unwrap();
        let row_opt = conn
            .query_row(
                "SELECT id, name, description, role_kind, source, runtime_id, model_id, reasoning_effort, skills_json, mcps_json, hooks_json, cli_tools_json, tools_policy_json, env_json, system_prompt, created_at, updated_at
                 FROM agents WHERE id = ?1 OR id = ?2",
                params![id, norm],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, Option<String>>(5)?,
                        row.get::<_, Option<String>>(6)?,
                        row.get::<_, Option<String>>(7)?,
                        row.get::<_, String>(8)?,
                        row.get::<_, String>(9)?,
                        row.get::<_, String>(10)?,
                        row.get::<_, String>(11)?,
                        row.get::<_, String>(12)?,
                        row.get::<_, String>(13)?,
                        row.get::<_, String>(14)?,
                        row.get::<_, String>(15)?,
                        row.get::<_, String>(16)?,
                    ))
                },
            )
            .optional()?;
        let Some((
            id,
            name,
            description,
            role_kind,
            source,
            runtime_id,
            model_id,
            reasoning_effort,
            skills_json,
            mcps_json,
            hooks_json,
            cli_json,
            policy_json,
            env_json,
            system_prompt,
            created_at,
            updated_at,
        )) = row_opt
        else {
            return Ok(None);
        };
        Ok(Some(AgentProfileRecord {
            id,
            name,
            description,
            role_kind,
            source,
            runtime_id,
            model_id,
            reasoning_effort,
            skills: serde_json::from_str(&skills_json)?,
            mcps: serde_json::from_str(&mcps_json)?,
            hooks: serde_json::from_str(&hooks_json)?,
            cli_tools: serde_json::from_str(&cli_json)?,
            tools_policy: serde_json::from_str(&policy_json)?,
            env: serde_json::from_str(&env_json)?,
            system_prompt,
            created_at,
            updated_at,
        }))
    }

    pub fn list_agents(&self) -> Result<Vec<AgentProfileRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, name, description, role_kind, source, runtime_id, model_id, reasoning_effort, skills_json, mcps_json, hooks_json, cli_tools_json, tools_policy_json, env_json, system_prompt, created_at, updated_at
             FROM agents ORDER BY source ASC, id ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, Option<String>>(7)?,
                row.get::<_, String>(8)?,
                row.get::<_, String>(9)?,
                row.get::<_, String>(10)?,
                row.get::<_, String>(11)?,
                row.get::<_, String>(12)?,
                row.get::<_, String>(13)?,
                row.get::<_, String>(14)?,
                row.get::<_, String>(15)?,
                row.get::<_, String>(16)?,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let (
                id,
                name,
                description,
                role_kind,
                source,
                runtime_id,
                model_id,
                reasoning_effort,
                skills_json,
                mcps_json,
                hooks_json,
                cli_json,
                policy_json,
                env_json,
                system_prompt,
                created_at,
                updated_at,
            ) = r?;
            out.push(AgentProfileRecord {
                id,
                name,
                description,
                role_kind,
                source,
                runtime_id,
                model_id,
                reasoning_effort,
                skills: serde_json::from_str(&skills_json)?,
                mcps: serde_json::from_str(&mcps_json)?,
                hooks: serde_json::from_str(&hooks_json)?,
                cli_tools: serde_json::from_str(&cli_json)?,
                tools_policy: serde_json::from_str(&policy_json)?,
                env: serde_json::from_str(&env_json)?,
                system_prompt,
                created_at,
                updated_at,
            });
        }
        Ok(out)
    }

    pub fn delete_agent(&self, id: &str) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM agents WHERE id = ?1", params![id])?;
        Ok(())
    }

    // ---- Shared Skills CRUD ----

    pub fn upsert_shared_skill(&self, skill: &SharedSkillRecord) -> Result<(), StoreError> {
        let tags_json = serde_json::to_string(&skill.tags)?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO shared_skills (id, name, description, source, source_path, content_md, tags_json, enabled, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(id) DO UPDATE SET
               name = excluded.name,
               description = excluded.description,
               source = excluded.source,
               source_path = excluded.source_path,
               content_md = excluded.content_md,
               tags_json = excluded.tags_json,
               enabled = excluded.enabled,
               updated_at = excluded.updated_at",
            params![
                skill.id,
                skill.name,
                skill.description,
                skill.source,
                skill.source_path,
                skill.content_md,
                tags_json,
                if skill.enabled { 1i64 } else { 0i64 },
                skill.created_at,
                skill.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_shared_skill(&self, id: &str) -> Result<Option<SharedSkillRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let row_opt = conn
            .query_row(
                "SELECT id, name, description, source, source_path, content_md, tags_json, enabled, created_at, updated_at
                 FROM shared_skills WHERE id = ?1",
                params![id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, Option<String>>(4)?,
                        row.get::<_, String>(5)?,
                        row.get::<_, String>(6)?,
                        row.get::<_, i64>(7)?,
                        row.get::<_, String>(8)?,
                        row.get::<_, String>(9)?,
                    ))
                },
            )
            .optional()?;
        let Some((
            id,
            name,
            description,
            source,
            source_path,
            content_md,
            tags_json,
            enabled,
            created_at,
            updated_at,
        )) = row_opt
        else {
            return Ok(None);
        };
        Ok(Some(SharedSkillRecord {
            id,
            name,
            description,
            source,
            source_path,
            content_md,
            tags: serde_json::from_str(&tags_json)?,
            enabled: enabled != 0,
            created_at,
            updated_at,
        }))
    }

    pub fn list_shared_skills(&self) -> Result<Vec<SharedSkillRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, name, description, source, source_path, content_md, tags_json, enabled, created_at, updated_at
             FROM shared_skills ORDER BY source ASC, id ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, i64>(7)?,
                row.get::<_, String>(8)?,
                row.get::<_, String>(9)?,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let (
                id,
                name,
                description,
                source,
                source_path,
                content_md,
                tags_json,
                enabled,
                created_at,
                updated_at,
            ) = r?;
            out.push(SharedSkillRecord {
                id,
                name,
                description,
                source,
                source_path,
                content_md,
                tags: serde_json::from_str(&tags_json)?,
                enabled: enabled != 0,
                created_at,
                updated_at,
            });
        }
        Ok(out)
    }

    pub fn delete_shared_skill(&self, id: &str) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM shared_skills WHERE id = ?1", params![id])?;
        Ok(())
    }

    // ---- Shared MCPs CRUD ----

    pub fn upsert_shared_mcp(&self, mcp: &SharedMcpRecord) -> Result<(), StoreError> {
        let args_json = serde_json::to_string(&mcp.args)?;
        let headers_json = serde_json::to_string(&mcp.headers)?;
        let env_json = serde_json::to_string(&mcp.env)?;
        let tags_json = serde_json::to_string(&mcp.tags)?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO shared_mcps (id, name, description, transport, command, args_json, url, headers_json, env_json, source, enabled, tags_json, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
             ON CONFLICT(id) DO UPDATE SET
               name = excluded.name,
               description = excluded.description,
               transport = excluded.transport,
               command = excluded.command,
               args_json = excluded.args_json,
               url = excluded.url,
               headers_json = excluded.headers_json,
               env_json = excluded.env_json,
               source = excluded.source,
               enabled = excluded.enabled,
               tags_json = excluded.tags_json,
               updated_at = excluded.updated_at",
            params![
                mcp.id,
                mcp.name,
                mcp.description,
                mcp.transport,
                mcp.command,
                args_json,
                mcp.url,
                headers_json,
                env_json,
                mcp.source,
                if mcp.enabled { 1i64 } else { 0i64 },
                tags_json,
                mcp.created_at,
                mcp.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_shared_mcp(&self, id: &str) -> Result<Option<SharedMcpRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let row_opt = conn
            .query_row(
                "SELECT id, name, description, transport, command, args_json, url, headers_json, env_json, source, enabled, tags_json, created_at, updated_at
                 FROM shared_mcps WHERE id = ?1",
                params![id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, Option<String>>(4)?,
                        row.get::<_, String>(5)?,
                        row.get::<_, Option<String>>(6)?,
                        row.get::<_, String>(7)?,
                        row.get::<_, String>(8)?,
                        row.get::<_, String>(9)?,
                        row.get::<_, i64>(10)?,
                        row.get::<_, String>(11)?,
                        row.get::<_, String>(12)?,
                        row.get::<_, String>(13)?,
                    ))
                },
            )
            .optional()?;
        let Some((
            id,
            name,
            description,
            transport,
            command,
            args_json,
            url,
            headers_json,
            env_json,
            source,
            enabled,
            tags_json,
            created_at,
            updated_at,
        )) = row_opt
        else {
            return Ok(None);
        };
        Ok(Some(SharedMcpRecord {
            id,
            name,
            description,
            transport,
            command,
            args: serde_json::from_str(&args_json)?,
            url,
            headers: serde_json::from_str(&headers_json)?,
            env: serde_json::from_str(&env_json)?,
            source,
            enabled: enabled != 0,
            tags: serde_json::from_str(&tags_json)?,
            created_at,
            updated_at,
        }))
    }

    pub fn list_shared_mcps(&self) -> Result<Vec<SharedMcpRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, name, description, transport, command, args_json, url, headers_json, env_json, source, enabled, tags_json, created_at, updated_at
             FROM shared_mcps ORDER BY source ASC, id ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, String>(8)?,
                row.get::<_, String>(9)?,
                row.get::<_, i64>(10)?,
                row.get::<_, String>(11)?,
                row.get::<_, String>(12)?,
                row.get::<_, String>(13)?,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let (
                id,
                name,
                description,
                transport,
                command,
                args_json,
                url,
                headers_json,
                env_json,
                source,
                enabled,
                tags_json,
                created_at,
                updated_at,
            ) = r?;
            out.push(SharedMcpRecord {
                id,
                name,
                description,
                transport,
                command,
                args: serde_json::from_str(&args_json)?,
                url,
                headers: serde_json::from_str(&headers_json)?,
                env: serde_json::from_str(&env_json)?,
                source,
                enabled: enabled != 0,
                tags: serde_json::from_str(&tags_json)?,
                created_at,
                updated_at,
            });
        }
        Ok(out)
    }

    pub fn delete_shared_mcp(&self, id: &str) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM shared_mcps WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn insert_flow(&self, flow: &FlowRecord) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO flows (flow_id, workspace_id, workflow_id, workflow_name, workflow_version, status, workflow_yaml, inputs_json, orchestrator_session_id, active_node_key, total_reworks, total_human_turns, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![
                flow.flow_id,
                flow.workspace_id,
                flow.workflow_id,
                flow.workflow_name,
                flow.workflow_version,
                flow.status,
                flow.workflow_yaml,
                flow.inputs_json,
                flow.orchestrator_session_id,
                flow.active_node_key,
                flow.total_reworks,
                flow.total_human_turns,
                flow.created_at,
                flow.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_flow(&self, flow_id: &str) -> Result<FlowRecord, StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT flow_id, workspace_id, workflow_id, workflow_name, workflow_version, status, workflow_yaml, inputs_json, orchestrator_session_id, active_node_key, total_reworks, total_human_turns, created_at, updated_at FROM flows WHERE flow_id = ?1",
            params![flow_id],
            |row| {
                Ok(FlowRecord {
                    flow_id: row.get(0)?,
                    workspace_id: row.get(1)?,
                    workflow_id: row.get(2)?,
                    workflow_name: row.get(3)?,
                    workflow_version: row.get(4)?,
                    status: row.get(5)?,
                    workflow_yaml: row.get(6)?,
                    inputs_json: row.get(7)?,
                    orchestrator_session_id: row.get(8)?,
                    active_node_key: row.get(9)?,
                    total_reworks: row.get(10)?,
                    total_human_turns: row.get(11)?,
                    created_at: row.get(12)?,
                    updated_at: row.get(13)?,
                })
            },
        )
        .optional()?
        .ok_or_else(|| StoreError::NotFound(format!("flow {flow_id}")))
    }

    pub fn list_flows_by_workspace(&self, workspace_id: &str) -> Result<Vec<FlowRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT flow_id, workspace_id, workflow_id, workflow_name, workflow_version, status, workflow_yaml, inputs_json, orchestrator_session_id, active_node_key, total_reworks, total_human_turns, created_at, updated_at FROM flows WHERE workspace_id = ?1 ORDER BY created_at DESC",
        )?;
        let rows = stmt.query_map(params![workspace_id], |row| {
            Ok(FlowRecord {
                flow_id: row.get(0)?,
                workspace_id: row.get(1)?,
                workflow_id: row.get(2)?,
                workflow_name: row.get(3)?,
                workflow_version: row.get(4)?,
                status: row.get(5)?,
                workflow_yaml: row.get(6)?,
                inputs_json: row.get(7)?,
                orchestrator_session_id: row.get(8)?,
                active_node_key: row.get(9)?,
                total_reworks: row.get(10)?,
                total_human_turns: row.get(11)?,
                created_at: row.get(12)?,
                updated_at: row.get(13)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn update_flow_status(
        &self,
        flow_id: &str,
        status: &str,
        active_node_key: Option<&str>,
    ) -> Result<(), StoreError> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE flows SET status = ?2, active_node_key = ?3, updated_at = ?4 WHERE flow_id = ?1",
            params![flow_id, status, active_node_key, now],
        )?;
        Ok(())
    }

    pub fn delete_flow(&self, flow_id: &str) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        let affected = conn.execute("DELETE FROM flows WHERE flow_id = ?1", params![flow_id])?;
        if affected == 0 {
            return Err(StoreError::NotFound(format!("flow {flow_id}")));
        }
        Ok(())
    }

    pub fn update_flow_workflow_yaml(&self, flow_id: &str, yaml: &str) -> Result<(), StoreError> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE flows SET workflow_yaml = ?2, updated_at = ?3 WHERE flow_id = ?1",
            params![flow_id, yaml, now],
        )?;
        Ok(())
    }

    pub fn increment_flow_counters(
        &self,
        flow_id: &str,
        rework_delta: u32,
        human_delta: u32,
    ) -> Result<(), StoreError> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE flows SET total_reworks = total_reworks + ?2, total_human_turns = total_human_turns + ?3, updated_at = ?4 WHERE flow_id = ?1",
            params![flow_id, rework_delta, human_delta, now],
        )?;
        Ok(())
    }

    pub fn append_event(
        &self,
        flow_id: &str,
        event_type: &str,
        actor: &str,
        node_key: Option<&str>,
        step_key: Option<&str>,
        payload: &serde_json::Value,
    ) -> Result<FlowEvent, StoreError> {
        let now = Utc::now();
        let now_str = now.to_rfc3339();
        let payload_json = serde_json::to_string(payload)?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO flow_events (flow_id, event_type, actor, node_key, step_key, payload_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![flow_id, event_type, actor, node_key, step_key, payload_json, now_str],
        )?;
        let seq = conn.last_insert_rowid();
        Ok(FlowEvent {
            seq,
            flow_id: flow_id.to_string(),
            event_type: event_type.to_string(),
            actor: actor.to_string(),
            node_key: node_key.map(ToString::to_string),
            step_key: step_key.map(ToString::to_string),
            payload: payload.clone(),
            created_at: now,
        })
    }

    pub fn list_events(&self, flow_id: &str) -> Result<Vec<FlowEvent>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT seq, flow_id, event_type, actor, node_key, step_key, payload_json, created_at FROM flow_events WHERE flow_id = ?1 ORDER BY seq ASC",
        )?;
        let rows = stmt.query_map(params![flow_id], |row| {
            let payload_str: String = row.get(6)?;
            let created_str: String = row.get(7)?;
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, Option<String>>(5)?,
                payload_str,
                created_str,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let (seq, flow_id, event_type, actor, node_key, step_key, payload_str, created_str) = r?;
            out.push(FlowEvent {
                seq,
                flow_id,
                event_type,
                actor,
                node_key,
                step_key,
                payload: serde_json::from_str(&payload_str)?,
                created_at: DateTime::parse_from_rfc3339(&created_str)
                    .map(|dt| dt.with_timezone(&Utc))
                    .unwrap_or_else(|_| Utc::now()),
            });
        }
        Ok(out)
    }

    pub fn upsert_node(&self, node: &NodeRecord) -> Result<(), StoreError> {
        let deps_json = serde_json::to_string(&node.depends_on)?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO node_instances (flow_id, node_key, parent_node_key, node_id, title, dir_rel_path, mode, status, depends_on_json, agent_id, runtime_id, model_id, attempts, rework_count, human_turns, started_at, finished_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)
             ON CONFLICT(flow_id, node_key) DO UPDATE SET
               status = excluded.status,
               depends_on_json = excluded.depends_on_json,
               agent_id = excluded.agent_id,
               runtime_id = excluded.runtime_id,
               model_id = excluded.model_id,
               attempts = excluded.attempts,
               rework_count = excluded.rework_count,
               human_turns = excluded.human_turns,
               started_at = excluded.started_at,
               finished_at = excluded.finished_at",
            params![
                node.flow_id,
                node.node_key,
                node.parent_node_key,
                node.node_id,
                node.title,
                node.dir_rel_path,
                node.mode,
                node.status,
                deps_json,
                node.agent_id,
                node.runtime_id,
                node.model_id,
                node.attempts,
                node.rework_count,
                node.human_turns,
                node.started_at,
                node.finished_at,
            ],
        )?;
        Ok(())
    }

    pub fn list_nodes(&self, flow_id: &str) -> Result<Vec<NodeRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT flow_id, node_key, parent_node_key, node_id, title, dir_rel_path, mode, status, depends_on_json, agent_id, runtime_id, model_id, attempts, rework_count, human_turns, started_at, finished_at
             FROM node_instances WHERE flow_id = ?1 ORDER BY dir_rel_path ASC",
        )?;
        let rows = stmt.query_map(params![flow_id], |row| {
            let deps_str: String = row.get(8)?;
            Ok((
                NodeRecord {
                    flow_id: row.get(0)?,
                    node_key: row.get(1)?,
                    parent_node_key: row.get(2)?,
                    node_id: row.get(3)?,
                    title: row.get(4)?,
                    dir_rel_path: row.get(5)?,
                    mode: row.get(6)?,
                    status: row.get(7)?,
                    depends_on: Vec::new(),
                    agent_id: row.get(9)?,
                    runtime_id: row.get(10)?,
                    model_id: row.get(11)?,
                    attempts: row.get(12)?,
                    rework_count: row.get(13)?,
                    human_turns: row.get(14)?,
                    started_at: row.get(15)?,
                    finished_at: row.get(16)?,
                },
                deps_str,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let (mut node, deps_str) = r?;
            node.depends_on = serde_json::from_str(&deps_str)?;
            out.push(node);
        }
        Ok(out)
    }

    pub fn get_node(&self, flow_id: &str, node_key: &str) -> Result<NodeRecord, StoreError> {
        self.list_nodes(flow_id)?
            .into_iter()
            .find(|n| n.node_key == node_key)
            .ok_or_else(|| StoreError::NotFound(format!("node {flow_id}:{node_key}")))
    }

    pub fn upsert_step(&self, step: &StepRecord) -> Result<(), StoreError> {
        let deps_json = serde_json::to_string(&step.depends_on)?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO step_runs (flow_id, node_key, step_key, step_id, title, dir_rel_path, status, depends_on_json, agent_id, runtime_id, model_id, resume_session_id, attempts, rework_count, human_turns, started_at, finished_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)
             ON CONFLICT(flow_id, step_key) DO UPDATE SET
               status = excluded.status,
               depends_on_json = excluded.depends_on_json,
               agent_id = excluded.agent_id,
               runtime_id = excluded.runtime_id,
               model_id = excluded.model_id,
               resume_session_id = excluded.resume_session_id,
               attempts = excluded.attempts,
               rework_count = excluded.rework_count,
               human_turns = excluded.human_turns,
               started_at = excluded.started_at,
               finished_at = excluded.finished_at",
            params![
                step.flow_id,
                step.node_key,
                step.step_key,
                step.step_id,
                step.title,
                step.dir_rel_path,
                step.status,
                deps_json,
                step.agent_id,
                step.runtime_id,
                step.model_id,
                step.resume_session_id,
                step.attempts,
                step.rework_count,
                step.human_turns,
                step.started_at,
                step.finished_at,
            ],
        )?;
        Ok(())
    }

    pub fn list_steps(&self, flow_id: &str) -> Result<Vec<StepRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT flow_id, node_key, step_key, step_id, title, dir_rel_path, status, depends_on_json, agent_id, runtime_id, model_id, resume_session_id, attempts, rework_count, human_turns, started_at, finished_at
             FROM step_runs WHERE flow_id = ?1 ORDER BY dir_rel_path ASC",
        )?;
        let rows = stmt.query_map(params![flow_id], |row| {
            let deps_str: String = row.get(7)?;
            Ok((
                StepRecord {
                    flow_id: row.get(0)?,
                    node_key: row.get(1)?,
                    step_key: row.get(2)?,
                    step_id: row.get(3)?,
                    title: row.get(4)?,
                    dir_rel_path: row.get(5)?,
                    status: row.get(6)?,
                    depends_on: Vec::new(),
                    agent_id: row.get(8)?,
                    runtime_id: row.get(9)?,
                    model_id: row.get(10)?,
                    resume_session_id: row.get(11)?,
                    attempts: row.get(12)?,
                    rework_count: row.get(13)?,
                    human_turns: row.get(14)?,
                    started_at: row.get(15)?,
                    finished_at: row.get(16)?,
                },
                deps_str,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let (mut s, deps_str) = r?;
            s.depends_on = serde_json::from_str(&deps_str)?;
            out.push(s);
        }
        Ok(out)
    }

    pub fn get_step(&self, flow_id: &str, step_key: &str) -> Result<StepRecord, StoreError> {
        self.list_steps(flow_id)?
            .into_iter()
            .find(|s| s.step_key == step_key)
            .ok_or_else(|| StoreError::NotFound(format!("step {flow_id}:{step_key}")))
    }

    pub fn update_step_resume_session(
        &self,
        flow_id: &str,
        step_key: &str,
        session_id: &str,
    ) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE step_runs SET resume_session_id = ?3 WHERE flow_id = ?1 AND step_key = ?2",
            params![flow_id, step_key, session_id],
        )?;
        Ok(())
    }

    pub fn insert_artifact_version(&self, art: &ArtifactVersionRecord) -> Result<(), StoreError> {
        let type_str = serde_json::to_string(&art.artifact_type)?;
        let changed_json = serde_json::to_string(&art.changed_files)?;
        let meta_json = serde_json::to_string(&art.metadata)?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO artifact_versions (flow_id, artifact_key, version, node_key, step_key, name, artifact_type, relative_path, blake3, size_bytes, mime, git_checkpoint_ref, changed_files_json, registered_by, metadata_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
            params![
                art.flow_id,
                art.artifact_key,
                art.version,
                art.node_key,
                art.step_key,
                art.name,
                type_str,
                art.relative_path,
                art.blake3,
                art.size_bytes as i64,
                art.mime,
                art.git_checkpoint_ref,
                changed_json,
                art.registered_by,
                meta_json,
                art.created_at,
            ],
        )?;
        Ok(())
    }

    pub fn list_artifact_versions(&self, flow_id: &str) -> Result<Vec<ArtifactVersionRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT flow_id, artifact_key, version, node_key, step_key, name, artifact_type, relative_path, blake3, size_bytes, mime, git_checkpoint_ref, changed_files_json, registered_by, metadata_json, created_at
             FROM artifact_versions WHERE flow_id = ?1 ORDER BY artifact_key ASC, version ASC",
        )?;
        let rows = stmt.query_map(params![flow_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, u32>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, String>(8)?,
                row.get::<_, i64>(9)?,
                row.get::<_, String>(10)?,
                row.get::<_, Option<String>>(11)?,
                row.get::<_, String>(12)?,
                row.get::<_, String>(13)?,
                row.get::<_, String>(14)?,
                row.get::<_, String>(15)?,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let (
                flow_id,
                artifact_key,
                version,
                node_key,
                step_key,
                name,
                type_str,
                relative_path,
                blake3,
                size_bytes,
                mime,
                git_checkpoint_ref,
                changed_json,
                registered_by,
                meta_json,
                created_at,
            ) = r?;
            out.push(ArtifactVersionRecord {
                flow_id,
                artifact_key,
                version,
                node_key,
                step_key,
                name,
                artifact_type: serde_json::from_str(&type_str)?,
                relative_path,
                blake3,
                size_bytes: size_bytes as u64,
                mime,
                git_checkpoint_ref,
                changed_files: serde_json::from_str(&changed_json)?,
                registered_by,
                metadata: serde_json::from_str(&meta_json)?,
                created_at,
            });
        }
        Ok(out)
    }

    pub fn latest_artifact_version(
        &self,
        flow_id: &str,
        artifact_key: &str,
    ) -> Result<Option<ArtifactVersionRecord>, StoreError> {
        Ok(self
            .list_artifact_versions(flow_id)?
            .into_iter()
            .filter(|a| a.artifact_key == artifact_key)
            .max_by_key(|a| a.version))
    }

    pub fn upsert_file_baseline(
        &self,
        flow_id: &str,
        rel_path: &str,
        blake3: &str,
    ) -> Result<(), StoreError> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO file_baselines (flow_id, rel_path, blake3, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(flow_id, rel_path) DO UPDATE SET blake3 = excluded.blake3, updated_at = excluded.updated_at",
            params![flow_id, rel_path, blake3, now],
        )?;
        Ok(())
    }

    pub fn list_file_baselines(&self, flow_id: &str) -> Result<Vec<(String, String)>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT rel_path, blake3 FROM file_baselines WHERE flow_id = ?1 ORDER BY rel_path ASC",
        )?;
        let rows = stmt.query_map(params![flow_id], |row| Ok((row.get(0)?, row.get(1)?)))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn upsert_approval(&self, apr: &ApprovalRecord) -> Result<(), StoreError> {
        let kind_json = serde_json::to_string(&apr.kind)?;
        let status_json = serde_json::to_string(&apr.status)?;
        let payload_json = serde_json::to_string(&apr.payload)?;
        let verdict_json = apr
            .verdict
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO approvals (approval_id, flow_id, node_key, step_key, kind, status, payload_json, verdict_json, resume_session_id, created_at, resolved_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT(approval_id) DO UPDATE SET
               status = excluded.status,
               verdict_json = excluded.verdict_json,
               resume_session_id = excluded.resume_session_id,
               resolved_at = excluded.resolved_at",
            params![
                apr.approval_id,
                apr.flow_id,
                apr.node_key,
                apr.step_key,
                kind_json,
                status_json,
                payload_json,
                verdict_json,
                apr.resume_session_id,
                apr.created_at,
                apr.resolved_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_approval(&self, approval_id: &str) -> Result<ApprovalRecord, StoreError> {
        let conn = self.conn.lock().unwrap();
        let row = conn
            .query_row(
                "SELECT approval_id, flow_id, node_key, step_key, kind, status, payload_json, verdict_json, resume_session_id, created_at, resolved_at FROM approvals WHERE approval_id = ?1",
                params![approval_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                        row.get::<_, String>(6)?,
                        row.get::<_, Option<String>>(7)?,
                        row.get::<_, Option<String>>(8)?,
                        row.get::<_, String>(9)?,
                        row.get::<_, Option<String>>(10)?,
                    ))
                },
            )
            .optional()?
            .ok_or_else(|| StoreError::NotFound(format!("approval {approval_id}")))?;
        Ok(ApprovalRecord {
            approval_id: row.0,
            flow_id: row.1,
            node_key: row.2,
            step_key: row.3,
            kind: serde_json::from_str(&row.4)?,
            status: serde_json::from_str(&row.5)?,
            payload: serde_json::from_str(&row.6)?,
            verdict: row.7.as_deref().map(serde_json::from_str).transpose()?,
            resume_session_id: row.8,
            created_at: row.9,
            resolved_at: row.10,
        })
    }

    pub fn list_approvals(&self, flow_id: &str) -> Result<Vec<ApprovalRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT approval_id, flow_id, node_key, step_key, kind, status, payload_json, verdict_json, resume_session_id, created_at, resolved_at FROM approvals WHERE flow_id = ?1 ORDER BY created_at ASC",
        )?;
        let rows = stmt.query_map(params![flow_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, Option<String>>(7)?,
                row.get::<_, Option<String>>(8)?,
                row.get::<_, String>(9)?,
                row.get::<_, Option<String>>(10)?,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let row = r?;
            out.push(ApprovalRecord {
                approval_id: row.0,
                flow_id: row.1,
                node_key: row.2,
                step_key: row.3,
                kind: serde_json::from_str(&row.4)?,
                status: serde_json::from_str(&row.5)?,
                payload: serde_json::from_str(&row.6)?,
                verdict: row.7.as_deref().map(serde_json::from_str).transpose()?,
                resume_session_id: row.8,
                created_at: row.9,
                resolved_at: row.10,
            });
        }
        Ok(out)
    }

    pub fn upsert_review_thread(&self, t: &InlineCommentThread) -> Result<(), StoreError> {
        let side_json = serde_json::to_string(&t.side)?;
        let sev_json = serde_json::to_string(&t.severity)?;
        let status_json = serde_json::to_string(&t.status)?;
        let comments_json = serde_json::to_string(&t.comments)?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO review_threads (thread_id, flow_id, artifact_key, patchset_version, file_path, side, line_start, line_end, quoted_snippet, severity, status, comments_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
             ON CONFLICT(thread_id) DO UPDATE SET patchset_version = excluded.patchset_version, line_start = excluded.line_start, line_end = excluded.line_end, status = excluded.status, comments_json = excluded.comments_json",
            params![
                t.thread_id,
                t.flow_id,
                t.artifact_key,
                t.patchset_version,
                t.file_path,
                side_json,
                t.line_start,
                t.line_end,
                t.quoted_snippet,
                sev_json,
                status_json,
                comments_json,
            ],
        )?;
        Ok(())
    }

    pub fn list_review_threads(
        &self,
        flow_id: &str,
        artifact_key: Option<&str>,
    ) -> Result<Vec<InlineCommentThread>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT thread_id, flow_id, artifact_key, patchset_version, file_path, side, line_start, line_end, quoted_snippet, severity, status, comments_json
             FROM review_threads WHERE flow_id = ?1 ORDER BY patchset_version ASC, line_start ASC",
        )?;
        let rows = stmt.query_map(params![flow_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, u32>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, u32>(6)?,
                row.get::<_, u32>(7)?,
                row.get::<_, String>(8)?,
                row.get::<_, String>(9)?,
                row.get::<_, String>(10)?,
                row.get::<_, String>(11)?,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let row = r?;
            if let Some(filter) = artifact_key {
                if row.2 != filter {
                    continue;
                }
            }
            let side: DiffSide = serde_json::from_str(&row.5)?;
            let severity: CommentSeverity = serde_json::from_str(&row.9)?;
            let status: ThreadStatus = serde_json::from_str(&row.10)?;
            let comments: Vec<InlineComment> = serde_json::from_str(&row.11)?;
            out.push(InlineCommentThread {
                thread_id: row.0,
                flow_id: row.1,
                artifact_key: row.2,
                patchset_version: row.3,
                file_path: row.4,
                side,
                line_start: row.6,
                line_end: row.7,
                quoted_snippet: row.8,
                severity,
                status,
                comments,
            });
        }
        Ok(out)
    }

    pub fn list_all_pending_approvals(&self) -> Result<Vec<ApprovalRecord>, StoreError> {
        let pending_status = serde_json::to_string(&ApprovalStatus::Pending)?;
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT approval_id, flow_id, node_key, step_key, kind, status, payload_json, verdict_json, resume_session_id, created_at, resolved_at FROM approvals WHERE status = ?1 ORDER BY created_at ASC",
        )?;
        let rows = stmt.query_map(params![pending_status], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, Option<String>>(7)?,
                row.get::<_, Option<String>>(8)?,
                row.get::<_, String>(9)?,
                row.get::<_, Option<String>>(10)?,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let row = r?;
            out.push(ApprovalRecord {
                approval_id: row.0,
                flow_id: row.1,
                node_key: row.2,
                step_key: row.3,
                kind: serde_json::from_str(&row.4)?,
                status: serde_json::from_str(&row.5)?,
                payload: serde_json::from_str(&row.6)?,
                verdict: row.7.as_deref().map(serde_json::from_str).transpose()?,
                resume_session_id: row.8,
                created_at: row.9,
                resolved_at: row.10,
            });
        }
        Ok(out)
    }

    pub fn append_transcript_item(
        &self,
        item: &NewTranscriptItem<'_>,
    ) -> Result<TranscriptItemRecord, StoreError> {
        let now = Utc::now().to_rfc3339();
        let meta_json = serde_json::to_string(&item.metadata)?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO transcript_items (flow_id, channel, node_key, step_key, attempt, role, runtime_id, model_id, content, metadata_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                item.flow_id,
                item.channel,
                item.node_key,
                item.step_key,
                item.attempt,
                item.role,
                item.runtime_id,
                item.model_id,
                item.content,
                meta_json,
                now,
            ],
        )?;
        let id = conn.last_insert_rowid();
        Ok(TranscriptItemRecord {
            id,
            flow_id: item.flow_id.to_string(),
            channel: item.channel.to_string(),
            node_key: item.node_key.map(ToString::to_string),
            step_key: item.step_key.map(ToString::to_string),
            attempt: item.attempt,
            role: item.role.to_string(),
            runtime_id: item.runtime_id.map(ToString::to_string),
            model_id: item.model_id.map(ToString::to_string),
            content: item.content.to_string(),
            metadata_json: meta_json,
            created_at: now,
        })
    }

    pub fn list_transcript_items(
        &self,
        flow_id: &str,
        channel: Option<&str>,
        node_key: Option<&str>,
        step_key: Option<&str>,
    ) -> Result<Vec<TranscriptItemRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, flow_id, channel, node_key, step_key, attempt, role, runtime_id, model_id, content, metadata_json, created_at
             FROM transcript_items WHERE flow_id = ?1 ORDER BY id ASC",
        )?;
        let rows = stmt.query_map(params![flow_id], |row| {
            Ok(TranscriptItemRecord {
                id: row.get(0)?,
                flow_id: row.get(1)?,
                channel: row.get(2)?,
                node_key: row.get(3)?,
                step_key: row.get(4)?,
                attempt: row.get(5)?,
                role: row.get(6)?,
                runtime_id: row.get(7)?,
                model_id: row.get(8)?,
                content: row.get(9)?,
                metadata_json: row.get(10)?,
                created_at: row.get(11)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            let rec = r?;
            if let Some(ch) = channel {
                if rec.channel != ch {
                    continue;
                }
            }
            if let Some(nk) = node_key {
                if rec.node_key.as_deref() != Some(nk) {
                    continue;
                }
            }
            if let Some(sk) = step_key {
                if rec.step_key.as_deref() != Some(sk) {
                    continue;
                }
            }
            out.push(rec);
        }
        Ok(out)
    }

    pub fn append_orchestrator_note(&self, flow_id: &str, note: &str) -> Result<(), StoreError> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO orchestrator_notes (flow_id, note, created_at) VALUES (?1, ?2, ?3)",
            params![flow_id, note, now],
        )?;
        Ok(())
    }

    pub fn list_orchestrator_notes(
        &self,
        flow_id: &str,
    ) -> Result<Vec<OrchestratorNoteRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, flow_id, note, created_at FROM orchestrator_notes WHERE flow_id = ?1 ORDER BY id ASC",
        )?;
        let rows = stmt.query_map(params![flow_id], |row| {
            Ok(OrchestratorNoteRecord {
                id: row.get(0)?,
                flow_id: row.get(1)?,
                note: row.get(2)?,
                created_at: row.get(3)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// 确定性渲染该工作流的 `README.md` 与 `RESUME.md`。
    pub fn render_flow_docs(&self, flow_id: &str) -> Result<(String, String), StoreError> {
        let flow = self.get_flow(flow_id)?;
        let nodes = self.list_nodes(flow_id)?;
        let steps = self.list_steps(flow_id)?;
        let artifacts = self.list_artifact_versions(flow_id)?;
        let approvals = self.list_approvals(flow_id)?;
        let notes = self.list_orchestrator_notes(flow_id)?;
        let readme = render_readme(&flow, &nodes, &steps, &artifacts, &approvals, &notes);
        let resume = render_resume(&flow, &nodes, &steps, &artifacts, &approvals);
        Ok((readme, resume))
    }
}

fn ensure_workspace_columns(conn: &Connection) -> Result<(), StoreError> {
    let mut stmt = conn.prepare("PRAGMA table_info(workspaces)")?;
    let cols: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    let migrations = [
        ("default_model", "ALTER TABLE workspaces ADD COLUMN default_model TEXT"),
        (
            "default_reasoning_effort",
            "ALTER TABLE workspaces ADD COLUMN default_reasoning_effort TEXT",
        ),
        (
            "skills_json",
            "ALTER TABLE workspaces ADD COLUMN skills_json TEXT NOT NULL DEFAULT '[]'",
        ),
        (
            "mcps_json",
            "ALTER TABLE workspaces ADD COLUMN mcps_json TEXT NOT NULL DEFAULT '[\"zeroflow-core\"]'",
        ),
        (
            "hooks_json",
            "ALTER TABLE workspaces ADD COLUMN hooks_json TEXT NOT NULL DEFAULT '[]'",
        ),
        (
            "cli_tools_json",
            "ALTER TABLE workspaces ADD COLUMN cli_tools_json TEXT NOT NULL DEFAULT '[\"zf\"]'",
        ),
        (
            "env_json",
            "ALTER TABLE workspaces ADD COLUMN env_json TEXT NOT NULL DEFAULT '{}'",
        ),
    ];
    for (col_name, sql) in migrations {
        if !cols.iter().any(|c| c == col_name) {
            conn.execute(sql, [])?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::{NOTES_END_MARKER, NOTES_START_MARKER};

    #[test]
    fn sqlite_wal_store_and_render_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("state.db")).unwrap();
        store
            .upsert_workspace(&WorkspaceRecord {
                id: "ws-1".into(),
                name: "demo".into(),
                root_path: dir.path().display().to_string(),
                default_runtime: "claude-code".into(),
                default_model: None,
                default_reasoning_effort: None,
                max_concurrency: 3,
                skills: Vec::new(),
                mcps: vec!["zeroflow-core".into()],
                hooks: Vec::new(),
                cli_tools: vec!["zf".into()],
                env: BTreeMap::new(),
                created_at: Utc::now().to_rfc3339(),
            })
            .unwrap();
        store
            .insert_flow(&FlowRecord {
                flow_id: "20261205-001".into(),
                workspace_id: "ws-1".into(),
                workflow_id: "feature-delivery".into(),
                workflow_name: "标准特性研发交付流".into(),
                workflow_version: "1.0.0".into(),
                status: "running".into(),
                workflow_yaml: "schema: zeroflow/v1".into(),
                inputs_json: "{}".into(),
                orchestrator_session_id: Some("claude:orch-1".into()),
                active_node_key: Some("clarify".into()),
                total_reworks: 0,
                total_human_turns: 1,
                created_at: "2026-12-05T14:00:00+08:00".into(),
                updated_at: "2026-12-05T14:05:00+08:00".into(),
            })
            .unwrap();
        store
            .upsert_node(&NodeRecord {
                flow_id: "20261205-001".into(),
                node_key: "clarify".into(),
                parent_node_key: None,
                node_id: "clarify".into(),
                title: "需求澄清".into(),
                dir_rel_path: "01-clarify".into(),
                mode: "standard".into(),
                status: "completed".into(),
                depends_on: vec![],
                agent_id: Some("analyst".into()),
                runtime_id: Some("claude-code".into()),
                model_id: Some("claude-sonnet-4-6".into()),
                attempts: 1,
                rework_count: 0,
                human_turns: 1,
                started_at: Some("2026-12-05T14:00:00+08:00".into()),
                finished_at: Some("2026-12-05T14:05:00+08:00".into()),
            })
            .unwrap();
        store
            .append_orchestrator_note("20261205-001", "确认采用无状态 JWT")
            .unwrap();

        let (readme, resume) = store.render_flow_docs("20261205-001").unwrap();
        assert!(readme.contains("需求澄清"));
        assert!(readme.contains(NOTES_START_MARKER));
        assert!(readme.contains("确认采用无状态 JWT"));
        assert!(readme.contains(NOTES_END_MARKER));
        assert!(resume.contains("claude:orch-1"));
        assert!(resume.contains("`clarify`"));

        // 测试 transcript 与多空间/全局待办查询
        assert_eq!(store.list_workspaces().unwrap().len(), 1);
        store
            .append_transcript_item(&NewTranscriptItem {
                flow_id: "20261205-001",
                channel: "orchestrator",
                node_key: None,
                step_key: None,
                attempt: 1,
                role: "human",
                runtime_id: Some("claude-code"),
                model_id: Some("claude-sonnet-4-6"),
                content: "请启动需求澄清",
                metadata: serde_json::json!({}),
            })
            .unwrap();
        let items = store
            .list_transcript_items("20261205-001", Some("orchestrator"), None, None)
            .unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].content, "请启动需求澄清");
    }

    #[test]
    fn runtime_agent_shared_assets_crud_and_legacy_workspace_migration() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("legacy.db");
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "CREATE TABLE workspaces (
                    id TEXT PRIMARY KEY,
                    name TEXT NOT NULL,
                    root_path TEXT NOT NULL UNIQUE,
                    default_runtime TEXT NOT NULL DEFAULT 'claude-code',
                    max_concurrency INTEGER NOT NULL DEFAULT 3,
                    created_at TEXT NOT NULL
                );
                INSERT INTO workspaces (id, name, root_path, default_runtime, max_concurrency, created_at)
                VALUES ('ws-old', 'OldWS', 'E:/old', 'codex', 2, '2026-01-01T00:00:00Z');",
            )
            .unwrap();
        }
        let store = Store::open(&db_path).unwrap();
        let ws = store.get_workspace("ws-old").unwrap().unwrap();
        assert_eq!(ws.default_runtime, "codex");
        assert_eq!(ws.mcps, vec!["zeroflow-core"]);

        let now = Utc::now().to_rfc3339();
        store
            .upsert_runtime_config(&RuntimeConfigRecord {
                runtime_id: "codex".into(),
                display_name: "Codex".into(),
                adapter_id: "codex".into(),
                enabled: true,
                binary_path: Some("C:/codex.exe".into()),
                default_model: Some("gpt-6.2-sol".into()),
                default_reasoning_effort: Some("high".into()),
                env: BTreeMap::from([("A".into(), "1".into())]),
                extra_args: vec![],
                last_scanned_at: Some(now.clone()),
                cached_scan_json: None,
                updated_at: now.clone(),
            })
            .unwrap();
        assert_eq!(
            store.get_runtime_config("codex").unwrap().unwrap().default_model.as_deref(),
            Some("gpt-6.2-sol")
        );

        store
            .upsert_shared_skill(&SharedSkillRecord {
                id: "rust-pro".into(),
                name: "Rust Pro".into(),
                description: "Rust skill".into(),
                source: "custom".into(),
                source_path: None,
                content_md: "# Rust".into(),
                tags: vec!["rust".into()],
                enabled: true,
                created_at: now.clone(),
                updated_at: now.clone(),
            })
            .unwrap();
        assert_eq!(store.list_shared_skills().unwrap().len(), 1);

        store
            .upsert_shared_mcp(&SharedMcpRecord {
                id: "github".into(),
                name: "GitHub".into(),
                description: "GH MCP".into(),
                transport: "stdio".into(),
                command: Some("npx".into()),
                args: vec!["-y".into(), "@modelcontextprotocol/server-github".into()],
                url: None,
                headers: BTreeMap::new(),
                env: BTreeMap::new(),
                source: "custom".into(),
                enabled: true,
                tags: vec![],
                created_at: now.clone(),
                updated_at: now.clone(),
            })
            .unwrap();
        assert_eq!(store.list_shared_mcps().unwrap().len(), 1);

        store
            .upsert_agent(&AgentProfileRecord {
                id: "dev-1".into(),
                name: "Dev".into(),
                description: "Coder".into(),
                role_kind: "executor".into(),
                source: "custom".into(),
                runtime_id: Some("codex".into()),
                model_id: Some("gpt-6.2-sol".into()),
                reasoning_effort: Some("high".into()),
                skills: vec!["rust-pro".into()],
                mcps: vec!["github".into()],
                hooks: vec![],
                cli_tools: vec!["cargo".into()],
                tools_policy: ToolsPolicy::default(),
                env: BTreeMap::new(),
                system_prompt: "Write Rust".into(),
                created_at: now.clone(),
                updated_at: now,
            })
            .unwrap();
        assert_eq!(store.get_agent("dev-1").unwrap().unwrap().skills, vec!["rust-pro"]);
    }
}

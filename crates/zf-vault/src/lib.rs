//! ZeroFlow `.zeroflow` 只读交付金库。

pub mod git_checkpoint;
pub mod handoff_snapshots;
pub mod history_read;
pub mod proc;
pub mod secrets;
pub mod template;
pub mod vault;

pub use handoff_snapshots::{
    handoff_flow_dir_in, handoff_snapshot_file_path, handoff_snapshot_file_path_in,
    remove_flow_handoff_snapshots, remove_scope_handoff_snapshot, resolve_handoff_snapshots_root,
    sanitize_snapshot_segment,
};
pub use history_read::{
    query_transcript_history, HistoryReadItem, HistoryReadPage, HistoryReadQuery,
    HistoryReadToolSummary,
};
pub use secrets::{SecretVault, VAULT_SECRET_PREFIX};

pub use vault::{
    ArtifactLineageInput, ArtifactVault, ChildNodeCheckItem, DeliverableAcceptanceItem,
    DeliverableCompleteness, FlowArchiveBundle, HumanReviewCheckItem, HumanReviewDeliverable,
    JournalMaterializeResult, NodeCompletionDeliverable, RecallOutput, RegisterInput, VaultError,
    WorkspaceToml, WriteCompletionDeliverableInput, WriteReviewDeliverableInput,
};

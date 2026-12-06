//! ZeroFlow `.zeroflow` 只读交付金库。

pub mod git_checkpoint;
pub mod template;
pub mod vault;

pub use vault::{
    ArtifactVault, DeliverableAcceptanceItem, DeliverableCompleteness, FlowArchiveBundle,
    RecallOutput, RegisterInput, VaultError, WorkspaceToml,
};

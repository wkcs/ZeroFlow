//! ZeroFlow 宿主装配、作用域令牌与零端口本地 IPC 网关。

pub mod bundle;
pub mod extension_hub;
pub mod host_api;
pub mod installer_bridge;
pub mod ipc;
pub mod plugin_config;
pub mod policy;
pub mod runtime_v3_validation;
pub mod shutdown_hooks;
pub mod token;
pub mod zpf_host;

pub use bundle::{
    apply_bundle, export_current_bundle, is_valid_bundle_id, parse_bundle_manifest,
    sanitize_config_for_bundle_export, switch_bundle_profile, validate_bundle_manifest,
    BundleApplyOptions, BundleApplyOutcome, BundleAssetRef, BundlePluginApplyStatus,
    BundlePluginEntry, BundleProfile, BundleStore, BundleSwitchOutcome, SavedBundleRecord,
    ZfBundleManifest, BUNDLE_SCHEMA_VERSION, MAX_BUNDLE_ASSETS, MAX_BUNDLE_CONTENT_BYTES,
    MAX_BUNDLE_PLUGINS, MAX_BUNDLE_PROFILES,
};

pub use extension_hub::{
    aggregate_approval_before_responses, aggregate_tool_before_responses, plugin_slug,
    validate_ui_entry_rel_path, validate_ui_slot_id, ApprovalBeforeDecision, ExtensionHub,
    IndexedCommand, IndexedHook, IndexedTool, IndexedUiSlot, IndexedWorkflowNode,
    PluginExtensionSnapshot, ResolvedPluginUiAsset, ToolBeforeDecision, DECLARED_HOOK_POINTS,
    MAX_PLUGIN_SLUG_LEN, MAX_UI_ASSET_BYTES, MAX_UI_DECLARATIVE_JSON_BYTES, MAX_UI_SLOTS_PER_PLUGIN,
    RESERVED_TOOL_NAMES, UI_ASSET_ROOT_PREFIX, WORKFLOW_NODE_PREFIX,
};

pub use host_api::{
    compute_caller_tag, intersect_permissions, parse_caller_identity, parse_caller_plugin_name,
    AuthenticatedCaller, CallerKey, DefaultStoreCapabilityBridge, HostApiContext,
    HostCapabilityBridge, HOST_API_PLUGIN_NAME, HOST_API_STATIC, MAX_KV_KEYS_PER_NAMESPACE,
    MAX_KV_KEY_LEN, MAX_KV_VALUE_BYTES, MAX_SECRETS_PER_NAMESPACE, MAX_SECRET_VALUE_BYTES,
    MAX_NOTIFY_PER_WINDOW, MAX_NOTIFY_SUMMARY_BYTES, MAX_NOTIFY_TITLE_BYTES,
    MAX_WORKSPACE_READ_BYTES, NOTIFY_RATE_WINDOW_SECS,
};
pub use installer_bridge::{
    normalize_install_spec, InstallPluginOutcome, InstallPluginRequest,
};

#[cfg(windows)]
pub use ipc::create_secured_pipe;
pub use ipc::{
    daemon_socket_endpoint, default_socket_endpoint, send_ipc_request, send_ipc_request_unbounded,
    start_ipc_server, IpcCommandHandler, IpcServerHandle, UnboundedIpcOutcome, VaultIpcHandler,
};
pub use plugin_config::{
    extract_secret_fields, plugin_namespace, MaskedPluginConfig, PluginConfigStore,
    SavedPluginConfig, MAX_SECRET_FIELD_NAME_LEN, SECRET_MASK,
};
pub use policy::{
    default_system_policy_path, resolve_effective_security_policy, resolve_policy_with_inputs,
    SecurityPolicyResolution, SecurityPolicyStatus, SECURITY_MODE_ENV, SYSTEM_POLICY_FILE_ENV,
    ZPF_SECURITY_MODE_ENV,
};
pub use shutdown_hooks::ShutdownCoordinator;
pub use token::{RunTokenSigner, TokenError};
pub use zpf_host::{
    default_plugins_dir, detect_bundled_plugins_dir, discover_dynamic_plugins, host_target_triple,
    infer_category_from_interfaces, is_core_plugin, sanitize_single_csp_net_host,
    sync_bundled_dynamic_plugins,
    DiscoveredDynamicPlugin, HostBootOptions, PluginDescriptor, ZeroFlowZpfHost, CORE_PLUGIN_NAMES,
    ZF_PUBLISHER,
};
pub use zpf_sdk::StaticPlugin;

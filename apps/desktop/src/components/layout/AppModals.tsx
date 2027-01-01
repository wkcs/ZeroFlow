import { open } from "@tauri-apps/plugin-dialog";
import { AlertTriangle, FolderOpen, MessageSquare, Play } from "lucide-react";
import { isTauriEnv } from "../../api";
import { useI18n } from "../../i18n";
import { makeDisconnectedHostStatus } from "../../stores/hostStore";
import { getSessionDisplayTitle } from "../../utils/sessionTitle";
import {
  LOCAL_HOST_ID,
  type AssetMarketCatalog,
  type FlowOverview,
  type FlowRecord,
  type HostId,
  type HostRecord,
  type HostStatusSnapshot,
  type MarketEntry,
  type PluginDescriptor,
  type RuntimeView,
  type SessionWorktreeLaunchOption,
  type SharedMcpServer,
  type SharedSkill,
  type WorkspaceRecord,
} from "../../types";
import type { AssetsSection } from "../../views/MarketView";
import type { OpsSection } from "../../views/OpsConsoleView";
import type { SettingsSection } from "../../views/SettingsView";
import { AboutModal } from "../AboutModal";
import { CommandPalette } from "../CommandPalette";
import { FlowLaunchForm } from "../flow/FlowLaunchForm";
import { OnboardingWizardModal } from "../OnboardingWizardModal";
import { resolveHostPhaseTone } from "../remote/HostScopeBar";
import { RemoteConnectModal } from "../remote/RemoteConnectModal";
import { RemotePathPickerModal } from "../remote/RemotePathPickerModal";
import { SettingsModal } from "../SettingsModal";
import {
  Button,
  Checkbox,
  Field,
  Input,
  Modal,
  NoticeBanner,
  SegmentedControl,
  Select,
  toast,
} from "../ui";
import {
  WorkspaceConfigModal,
  type WorkspaceConfigTab,
} from "../WorkspaceConfigModal";
import {
  RemoveWorktreeDialog,
  type RemoveWorktreeTarget,
} from "../worktree/RemoveWorktreeDialog";
import { WorktreeLaunchPicker } from "../worktree/WorktreeLaunchPicker";

export interface AppModalsProps {
  hasRemoteHosts: boolean;
  hosts: HostRecord[];
  statuses: Record<string, HostStatusSnapshot>;
  // 添加项目
  wsModalOpen: boolean;
  setWsModalOpen: (v: boolean) => void;
  newWsHostId: HostId;
  setNewWsHostId: (v: HostId) => void;
  newWsName: string;
  setNewWsName: (v: string) => void;
  newWsPath: string;
  setNewWsPath: (v: string) => void;
  newWsTargetHost: HostRecord | null;
  newWsTargetOnline: boolean;
  getLocalProjectPathPlaceholder: () => string;
  handleBindProject: () => void;
  remoteDirPickerOpen: boolean;
  setRemoteDirPickerOpen: (v: boolean) => void;
  // 新建会话
  newSessionTarget: { hostId: HostId; workspaceId: string } | null;
  setNewSessionTarget: (v: { hostId: HostId; workspaceId: string } | null) => void;
  newSessionWs: WorkspaceRecord | null;
  newSessionWsId: string | null;
  newSessionMode: "workflow" | "chat";
  setNewSessionMode: (v: "workflow" | "chat") => void;
  newSessionWorktree: SessionWorktreeLaunchOption;
  setNewSessionWorktree: (v: SessionWorktreeLaunchOption) => void;
  worktreeConfigRevision: number;
  creatingSession: boolean;
  sortedMarketEntries: MarketEntry[];
  assetCatalog: AssetMarketCatalog;
  selectedMarketKey: string;
  setSelectedMarketKey: (v: string) => void;
  marketOptionKey: (m: MarketEntry) => string;
  newSessionYaml: string | null;
  newSessionInputs: Record<string, unknown>;
  setNewSessionInputs: (v: Record<string, unknown>) => void;
  newSessionInvalidKeys: string[];
  setNewSessionInvalidKeys: (v: string[]) => void;
  customFlowId: string;
  setCustomFlowId: (v: string) => void;
  newSessionOrchMode: string;
  setNewSessionOrchMode: (v: string) => void;
  extractLaunchHintText: (inputs: Record<string, unknown>) => string;
  handleCreatePlainChat: (
    hostId: HostId,
    wsId: string,
    worktree?: SessionWorktreeLaunchOption | null
  ) => void;
  handleCreateSession: () => void;
  // 删除会话
  deleteFlowTarget: { hostId: HostId; workspaceId: string; flow: FlowRecord } | null;
  closeDeleteFlowModal: () => void;
  deleteFlowRunning: boolean;
  deleteFlowUnfinished: boolean;
  deleteFlowNeedsAck: boolean;
  deleteFlowAcknowledged: boolean;
  setDeleteFlowAcknowledged: (v: boolean) => void;
  deleteFlowActiveSummary: string;
  handleConfirmDeleteSession: () => void;
  // 删除项目
  deleteWsTarget: { hostId: HostId; workspace: WorkspaceRecord } | null;
  closeDeleteWsModal: () => void;
  deletingWorkspace: boolean;
  deleteWsFlows: FlowRecord[];
  deleteWsRunningCount: number;
  deleteWsUnfinishedCount: number;
  deleteWsAcknowledged: boolean;
  setDeleteWsAcknowledged: (v: boolean) => void;
  handleConfirmDeleteWorkspace: () => void;
  // 项目配置
  configWsTarget: { hostId: HostId; workspace: WorkspaceRecord } | null;
  configWsInitialTab: WorkspaceConfigTab;
  setConfigWsTarget: (v: { hostId: HostId; workspace: WorkspaceRecord } | null) => void;
  openWorkspaceConfig: (
    hostId: HostId,
    ws: WorkspaceRecord,
    tab?: WorkspaceConfigTab
  ) => void;
  onWorkspaceConfigSaved: (targetHost: HostId, updated: WorkspaceRecord) => void;
  // 全局共享 Worktree 删除弹窗
  removeWorktreeTarget: RemoveWorktreeTarget | null;
  setRemoveWorktreeTarget: (v: RemoveWorktreeTarget | null) => void;
  onWorktreeRemoved: (wsId: string) => void;
  // 远程连接、设置、关于、命令面板、初始化向导
  remoteModalOpen: boolean;
  setRemoteModalOpen: (v: boolean) => void;
  onConnectedRemoteHost: (hostId: HostId) => void;
  settingsOpen: boolean;
  setSettingsOpen: (v: boolean) => void;
  settingsSection: SettingsSection;
  openSettings: (sec?: SettingsSection) => void;
  runtimeConfigs: RuntimeView[];
  setRuntimeConfigs: (v: RuntimeView[]) => void;
  plugins: PluginDescriptor[];
  setPlugins: (v: PluginDescriptor[]) => void;
  sharedSkills: SharedSkill[];
  setSharedSkills: (v: SharedSkill[]) => void;
  sharedMcps: SharedMcpServer[];
  setSharedMcps: (v: SharedMcpServer[]) => void;
  onOpenAssetPackages: (sec: AssetsSection) => void;
  aboutOpen: boolean;
  setAboutOpen: (v: boolean) => void;
  cmdPaletteOpen: boolean;
  setCmdPaletteOpen: (v: boolean) => void;
  flowOverviews: FlowOverview[];
  localWorkspaces: WorkspaceRecord[];
  pendingCount: number;
  onNavigateTab: (tab: "tower" | "approvals" | "market" | "studio" | "ops" | "assistants" | "flow") => void;
  onOpenOpsSection: (sec: OpsSection) => void;
  onOpenFlowLocal: (wsId: string, flowId: string) => void;
  openNewSessionModal: (hostId: HostId, wsId: string) => void;
  openAddProjectModal: (hostId: HostId) => void;
  handleToggleThemeFromContext: () => void;
  onboardingOpen: boolean;
  onOpenOnboarding: () => void;
  onCloseOnboarding: () => void;
  onOnboardingWorkspaceCreated: (ws: WorkspaceRecord) => Promise<void>;
}

/** App 顶层全局弹窗聚合容器（保持 App.tsx 主体聚焦布局与状态流转）。 */
export function AppModals(p: AppModalsProps) {
  const { t } = useI18n();

  return (
    <>
      {/* 添加项目 Modal（支持选择本机或任意在线远端主机） */}
      <Modal
        open={p.wsModalOpen}
        onClose={() => p.setWsModalOpen(false)}
        title={t("nav.addProject")}
        footer={
          <>
            <Button variant="ghost" onClick={() => p.setWsModalOpen(false)}>
              {t("common.cancel")}
            </Button>
            <Button
              variant="primary"
              disabled={!p.newWsName.trim() || !p.newWsPath.trim() || !p.newWsTargetOnline}
              onClick={p.handleBindProject}
            >
              {t("common.add")}
            </Button>
          </>
        }
      >
        {p.hasRemoteHosts && (
          <Field label="目标主机">
            <Select
              aria-label="选择项目所属目标主机"
              value={p.newWsHostId}
              onChange={(e) => {
                p.setNewWsHostId(e.target.value);
                p.setNewWsPath("");
              }}
            >
              <option value={LOCAL_HOST_ID}>本机</option>
              {p.hosts.map((host) => {
                const st = p.statuses[host.id] ?? makeDisconnectedHostStatus(host.id);
                const label = resolveHostPhaseTone(st.phase).label;
                return (
                  <option key={host.id} value={host.id}>
                    {host.name} ({label})
                  </option>
                );
              })}
            </Select>
          </Field>
        )}
        {p.newWsHostId !== LOCAL_HOST_ID && !p.newWsTargetOnline && (
          <NoticeBanner tone="warn" icon={<AlertTriangle size={14} strokeWidth={1.5} />}>
            远端主机「{p.newWsTargetHost?.name ?? p.newWsHostId}」当前未连接，请先连接后再浏览目录或添加项目。
          </NoticeBanner>
        )}
        <Field label={t("nav.projectName")}>
          <Input
            placeholder="ZeroFlow"
            value={p.newWsName}
            onChange={(e) => p.setNewWsName(e.target.value)}
          />
        </Field>
        <Field
          label={
            p.newWsHostId !== LOCAL_HOST_ID
              ? `${t("nav.remotePath")} (${p.newWsTargetHost?.name ?? p.newWsHostId})`
              : t("nav.localPath")
          }
        >
          <div style={{ display: "flex", gap: 8 }}>
            <Input
              className="zf-mono"
              placeholder={
                p.newWsHostId !== LOCAL_HOST_ID
                  ? "/home/user/projects/demo"
                  : p.getLocalProjectPathPlaceholder()
              }
              value={p.newWsPath}
              onChange={(e) => p.setNewWsPath(e.target.value)}
            />
            <Button
              variant="secondary"
              disabled={p.newWsHostId !== LOCAL_HOST_ID && !p.newWsTargetOnline}
              onClick={async () => {
                if (p.newWsHostId !== LOCAL_HOST_ID) {
                  p.setRemoteDirPickerOpen(true);
                  return;
                }
                if (!isTauriEnv()) return;
                const picked = await open({ directory: true, multiple: false });
                if (typeof picked === "string") {
                  p.setNewWsPath(picked);
                  if (!p.newWsName.trim()) {
                    const seg = picked.replace(/[\\/]+$/, "").split(/[\\/]/).pop();
                    if (seg) p.setNewWsName(seg);
                  }
                }
              }}
            >
              <FolderOpen size={14} /> 浏览
            </Button>
          </div>
        </Field>
      </Modal>

      {/* 新建会话 Modal */}
      <Modal
        open={p.newSessionTarget !== null}
        onClose={() => p.setNewSessionTarget(null)}
        title={
          p.newSessionWs
            ? `${p.newSessionMode === "chat" ? "新建普通对话" : "新建会话"} · ${p.newSessionWs.name}`
            : "新建会话"
        }
        size="md"
        footer={
          <>
            <Button variant="ghost" onClick={() => p.setNewSessionTarget(null)}>
              取消
            </Button>
            <Button
              variant="primary"
              size="md"
              disabled={
                p.creatingSession ||
                (p.newSessionMode === "workflow" && p.sortedMarketEntries.length === 0)
              }
              onClick={() =>
                p.newSessionMode === "chat"
                  ? p.newSessionTarget &&
                    p.handleCreatePlainChat(
                      p.newSessionTarget.hostId,
                      p.newSessionTarget.workspaceId,
                      p.newSessionWorktree
                    )
                  : p.handleCreateSession()
              }
            >
              <Play size={14} strokeWidth={1.5} /> {p.creatingSession ? "创建中…" : "创建"}
            </Button>
          </>
        }
      >
        <div style={{ display: "flex", flexDirection: "column", gap: 14 }}>
          <SegmentedControl
            size="sm"
            value={p.newSessionMode}
            onChange={p.setNewSessionMode}
            options={[
              { value: "workflow", label: "工作流会话" },
              { value: "chat", label: "普通对话" },
            ]}
          />

          {p.newSessionWsId && (
            <WorktreeLaunchPicker
              key={`${p.newSessionWsId}:${p.worktreeConfigRevision}`}
              workspaceId={p.newSessionWsId}
              value={p.newSessionWorktree}
              onChange={p.setNewSessionWorktree}
              hintText={
                p.newSessionMode === "workflow"
                  ? p.extractLaunchHintText(p.newSessionInputs)
                  : undefined
              }
              onOpenProjectWorktreeConfig={
                p.newSessionWs && p.newSessionTarget
                  ? () =>
                      p.openWorkspaceConfig(
                        p.newSessionTarget!.hostId,
                        p.newSessionWs!,
                        "worktree"
                      )
                  : undefined
              }
            />
          )}

          {p.newSessionMode === "chat" ? (
            <NoticeBanner tone="info" icon={<MessageSquare size={14} strokeWidth={1.5} />}>
              普通对话不编排工作流，直接使用运行时的开发能力在选定工作目录中工作，并自动接入 ZeroFlow 统一提问与权限审批（禁用原生提问，内置 `zeroflow-ui` MCP 与 `zf` 工具）；运行时与模型在对话输入框中按需选择，创建后即可直接开始对话。
            </NoticeBanner>
          ) : (
            <>
              <Field label="工作流资产">
                <Select
                  value={p.selectedMarketKey}
                  onChange={(e) => p.setSelectedMarketKey(e.target.value)}
                >
                  {p.sortedMarketEntries.map((m) => {
                    const matchedWf = p.assetCatalog.workflows.find(
                      (w) =>
                        w.entry_key === p.marketOptionKey(m) ||
                        (w.plugin_id === m.id && w.version === m.version)
                    );
                    const labelId = matchedWf?.id ?? m.id;
                    return (
                      <option key={p.marketOptionKey(m)} value={p.marketOptionKey(m)}>
                        {m.name} ({labelId}@{m.version})
                      </option>
                    );
                  })}
                </Select>
              </Field>
              <FlowLaunchForm
                workflowYaml={p.newSessionYaml}
                values={p.newSessionInputs}
                onChangeValues={(next) => {
                  p.setNewSessionInputs(next);
                  if (p.newSessionInvalidKeys.length > 0) p.setNewSessionInvalidKeys([]);
                }}
                invalidKeys={p.newSessionInvalidKeys}
                customFlowId={p.customFlowId}
                onChangeCustomFlowId={p.setCustomFlowId}
                orchestrationMode={p.newSessionOrchMode}
                onChangeOrchestrationMode={p.setNewSessionOrchMode}
              />
            </>
          )}
        </div>
      </Modal>

      {/* 删除会话确认 Modal */}
      <Modal
        open={p.deleteFlowTarget !== null}
        onClose={p.closeDeleteFlowModal}
        title={p.deleteFlowRunning ? "删除运行中的工作流" : "删除会话"}
        footer={
          <>
            <Button variant="ghost" onClick={p.closeDeleteFlowModal}>
              取消
            </Button>
            <Button
              variant="danger"
              disabled={p.deleteFlowNeedsAck && !p.deleteFlowAcknowledged}
              onClick={p.handleConfirmDeleteSession}
            >
              {p.deleteFlowRunning ? "终止运行并删除" : "确认删除"}
            </Button>
          </>
        }
      >
        <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
          <div style={{ fontSize: "var(--zf-text-sm)", color: "var(--zf-text-secondary)" }}>
            删除会话{" "}
            <strong>
              {p.deleteFlowTarget ? getSessionDisplayTitle(p.deleteFlowTarget.flow) : ""}
            </strong>{" "}
            及关联交付记录？此操作不可撤销。
          </div>
          {p.deleteFlowRunning ? (
            <NoticeBanner tone="warn" icon={<AlertTriangle size={14} strokeWidth={1.5} />}>
              该工作流正在运行{p.deleteFlowActiveSummary}。删除将立即终止正在运行的任务，并永久清除全部节点任务、对话记录、交付物与审批记录。
            </NoticeBanner>
          ) : p.deleteFlowUnfinished ? (
            <NoticeBanner tone="warn" icon={<AlertTriangle size={14} strokeWidth={1.5} />}>
              该工作流尚未结束，删除后全部节点任务、对话记录、交付物与审批记录将被永久清除。
            </NoticeBanner>
          ) : null}
          {p.deleteFlowNeedsAck && (
            <Checkbox
              checked={p.deleteFlowAcknowledged}
              onChange={p.setDeleteFlowAcknowledged}
              label={
                p.deleteFlowRunning
                  ? "我已知晓：删除将立即终止正在运行的任务并永久清除全部记录"
                  : "我已知晓：删除后不可恢复"
              }
            />
          )}
        </div>
      </Modal>

      {/* 删除项目确认 Modal */}
      <Modal
        open={p.deleteWsTarget !== null}
        onClose={() => {
          if (p.deletingWorkspace) return;
          p.closeDeleteWsModal();
        }}
        title={p.deleteWsRunningCount > 0 ? "删除运行中的项目" : t("nav.deleteProject")}
        size="md"
        footer={
          <>
            <Button
              variant="ghost"
              disabled={p.deletingWorkspace}
              onClick={p.closeDeleteWsModal}
            >
              取消
            </Button>
            <Button
              variant="danger"
              disabled={!p.deleteWsAcknowledged || p.deletingWorkspace}
              onClick={p.handleConfirmDeleteWorkspace}
            >
              {p.deletingWorkspace
                ? "删除中…"
                : p.deleteWsRunningCount > 0
                  ? "终止运行并删除项目"
                  : "确认删除项目"}
            </Button>
          </>
        }
      >
        <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
          <div style={{ fontSize: "var(--zf-text-sm)", color: "var(--zf-text-secondary)" }}>
            删除项目 <strong>{p.deleteWsTarget?.workspace.name ?? ""}</strong>
            {p.deleteWsFlows.length > 0
              ? ` 及其全部 ${p.deleteWsFlows.length} 个会话与关联交付记录`
              : " 及其关联配置"}
            ？此操作不可撤销。
          </div>
          {p.deleteWsTarget && (
            <div
              className="zf-mono"
              style={{
                fontSize: "var(--zf-text-2xs)",
                color: "var(--zf-text-muted)",
                overflowWrap: "anywhere",
              }}
            >
              {p.deleteWsTarget.workspace.root_path}
            </div>
          )}
          {p.deleteWsRunningCount > 0 ? (
            <NoticeBanner tone="warn" icon={<AlertTriangle size={14} strokeWidth={1.5} />}>
              该项目下有 {p.deleteWsRunningCount} 个正在运行的工作流会话。删除将立即终止正在运行的任务，并永久清除项目下全部节点任务、对话记录、交付物与审批记录。
            </NoticeBanner>
          ) : p.deleteWsUnfinishedCount > 0 ? (
            <NoticeBanner tone="warn" icon={<AlertTriangle size={14} strokeWidth={1.5} />}>
              该项目下有 {p.deleteWsUnfinishedCount} 个尚未结束的工作流会话。删除后全部节点任务、对话记录、交付物与审批记录将被永久清除。
            </NoticeBanner>
          ) : null}
          <NoticeBanner tone="info">
            仅解除 ZeroFlow 的项目绑定，并清除受管数据与项目目录下的 .zeroflow 镜像，不会删除项目目录中的源代码文件。
          </NoticeBanner>
          <Checkbox
            checked={p.deleteWsAcknowledged}
            onChange={p.setDeleteWsAcknowledged}
            label={
              p.deleteWsRunningCount > 0
                ? "我已知晓：删除将立即终止正在运行的任务并永久清除项目下全部记录"
                : "我已知晓：删除后该项目及其全部会话不可恢复"
            }
          />
        </div>
      </Modal>

      {/* 项目配置 Modal */}
      <WorkspaceConfigModal
        open={p.configWsTarget !== null}
        hostId={p.configWsTarget?.hostId ?? LOCAL_HOST_ID}
        workspace={p.configWsTarget?.workspace ?? null}
        initialTab={p.configWsInitialTab}
        sharedSkills={p.sharedSkills}
        sharedMcps={p.sharedMcps}
        onClose={() => p.setConfigWsTarget(null)}
        onSaved={(updated) => {
          const targetHost = p.configWsTarget?.hostId ?? LOCAL_HOST_ID;
          p.onWorkspaceConfigSaved(targetHost, updated);
          toast.ok(`已保存项目「${updated.name}」配置`);
        }}
      />

      {/* 全局共享 Worktree 安全删除体检弹窗 */}
      <RemoveWorktreeDialog
        open={p.removeWorktreeTarget !== null}
        target={p.removeWorktreeTarget}
        onClose={() => p.setRemoveWorktreeTarget(null)}
        onRemoved={() => {
          if (p.removeWorktreeTarget) {
            p.onWorktreeRemoved(p.removeWorktreeTarget.workspaceId);
          }
        }}
      />

      {/* 远端目录选择器 */}
      {p.newWsHostId !== LOCAL_HOST_ID && (
        <RemotePathPickerModal
          open={p.remoteDirPickerOpen}
          hostId={p.newWsHostId}
          onClose={() => p.setRemoteDirPickerOpen(false)}
          mode="directory"
          title="选择远端项目目录"
          hostLabel={p.newWsTargetHost?.name ?? p.newWsHostId}
          initialPath={p.newWsPath || undefined}
          onSelect={(picked) => {
            p.setNewWsPath(picked);
            if (!p.newWsName.trim()) {
              const seg = picked.replace(/[\\/]+$/, "").split(/[\\/]/).pop();
              if (seg) p.setNewWsName(seg);
            }
          }}
        />
      )}

      {/* 快捷添加 SSH / 粘贴配对码弹窗 */}
      <RemoteConnectModal
        open={p.remoteModalOpen}
        onClose={() => p.setRemoteModalOpen(false)}
        onManageHosts={() => p.openSettings("remote")}
        onConnectedHost={p.onConnectedRemoteHost}
      />

      {/* 独立居中设置弹窗 */}
      <SettingsModal
        open={p.settingsOpen}
        onClose={() => p.setSettingsOpen(false)}
        initialSection={p.settingsSection}
        runtimeConfigs={p.runtimeConfigs}
        onRuntimeConfigsUpdated={p.setRuntimeConfigs}
        plugins={p.plugins}
        onPluginsUpdated={p.setPlugins}
        onOpenAssetPackages={() => p.onOpenAssetPackages("packages")}
        isRemote={false}
        remoteLabel={null}
        onOpenOnboarding={p.onOpenOnboarding}
        onOpenAbout={() => p.setAboutOpen(true)}
      />

      <AboutModal open={p.aboutOpen} onClose={() => p.setAboutOpen(false)} />

      <CommandPalette
        open={p.cmdPaletteOpen}
        onClose={() => p.setCmdPaletteOpen(false)}
        overviews={p.flowOverviews}
        workspaces={p.localWorkspaces}
        pendingApprovals={p.pendingCount}
        onNavigateTab={p.onNavigateTab}
        onOpenOpsSection={p.onOpenOpsSection}
        onOpenSettings={() => p.openSettings()}
        onOpenSettingsSection={(sec) => p.openSettings(sec)}
        onOpenFlow={p.onOpenFlowLocal}
        onNewSession={(wsId) => p.openNewSessionModal(LOCAL_HOST_ID, wsId)}
        onAddWorkspace={() => p.openAddProjectModal(LOCAL_HOST_ID)}
        onOpenRemoteConnect={() => p.openSettings("remote")}
        onToggleTheme={p.handleToggleThemeFromContext}
        onOpenAbout={() => p.setAboutOpen(true)}
      />

      <OnboardingWizardModal
        open={p.onboardingOpen}
        onClose={p.onCloseOnboarding}
        runtimeConfigs={p.runtimeConfigs}
        onRuntimeConfigsUpdated={p.setRuntimeConfigs}
        sharedSkills={p.sharedSkills}
        onSharedSkillsUpdated={p.setSharedSkills}
        sharedMcps={p.sharedMcps}
        onSharedMcpsUpdated={p.setSharedMcps}
        isRemote={false}
        onWorkspaceCreated={p.onOnboardingWorkspaceCreated}
      />
    </>
  );
}

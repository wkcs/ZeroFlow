import { useState } from "react";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import {
  ArrowRight,
  BookOpen,
  CheckCircle2,
  Cpu,
  Download,
  FolderOpen,
  FolderPlus,
  Plug,
  RefreshCw,
  Sparkles,
  Terminal,
} from "lucide-react";
import { api, isTauriEnv } from "../api";
import type {
  RuntimeView,
  SharedMcpServer,
  SharedSkill,
  WorkspaceRecord,
} from "../types";
import { Badge, Button, Card, Field, Input, Modal, toast } from "./ui";

interface Props {
  open: boolean;
  onClose: () => void;
  runtimeConfigs: RuntimeView[];
  onRuntimeConfigsUpdated: (next: RuntimeView[]) => void;
  sharedSkills: SharedSkill[];
  onSharedSkillsUpdated: (next: SharedSkill[]) => void;
  sharedMcps: SharedMcpServer[];
  onSharedMcpsUpdated: (next: SharedMcpServer[]) => void;
  onWorkspaceCreated: (ws: WorkspaceRecord) => Promise<void>;
  isRemote?: boolean;
}

const LOGIN_HINTS: Record<string, string> = {
  "claude-code": "终端执行: claude login",
  codex: "终端执行: codex login",
  opencode: "终端执行: opencode auth login",
  cursor: "终端执行: cursor-agent login",
};

export function OnboardingWizardModal({
  open,
  onClose,
  runtimeConfigs,
  onRuntimeConfigsUpdated,
  sharedSkills,
  onSharedSkillsUpdated,
  sharedMcps,
  onSharedMcpsUpdated,
  onWorkspaceCreated,
  isRemote = false,
}: Props) {
  const [step, setStep] = useState<1 | 2 | 3>(1);
  const [scanningRt, setScanningRt] = useState(false);
  const [importingAssets, setImportingAssets] = useState(false);
  const [wsName, setWsName] = useState("");
  const [wsPath, setWsPath] = useState("");
  const [creatingWs, setCreatingWs] = useState(false);

  const readyCount = runtimeConfigs.filter((r) => r.status === "ready").length;

  const handleScanRuntimes = async () => {
    setScanningRt(true);
    try {
      const list = await api.scanLocalRuntimes();
      onRuntimeConfigsUpdated(list);
      toast.ok(`检测到 ${list.filter((r) => r.status === "ready").length}/${list.length} 个就绪运行时`);
    } catch (e) {
      toast.err(String(e));
    } finally {
      setScanningRt(false);
    }
  };

  const handleImportLocalAssets = async () => {
    setImportingAssets(true);
    try {
      const [sks, mcps] = await Promise.all([api.scanLocalSkills(), api.scanLocalMcps()]);
      onSharedSkillsUpdated(sks);
      onSharedMcpsUpdated(mcps);
      toast.ok(`已同步本机 ${sks.length} 个 Skills 与 ${mcps.length} 个 MCP`);
    } catch (e) {
      toast.err(String(e));
    } finally {
      setImportingAssets(false);
    }
  };

  const handleCreateProject = async () => {
    if (!wsName.trim() || !wsPath.trim()) return;
    setCreatingWs(true);
    try {
      const ws = await api.registerWorkspace(wsName.trim(), wsPath.trim());
      await onWorkspaceCreated(ws);
      toast.ok(`已绑定项目「${ws.name}」，欢迎使用 ZeroFlow`);
      onClose();
    } catch (e) {
      toast.err(String(e));
    } finally {
      setCreatingWs(false);
    }
  };

  return (
    <Modal
      open={open}
      onClose={onClose}
      title="欢迎使用 ZeroFlow · 60 秒工程环境初始化"
      subtitle="三步完成本机 AI 运行时探测、资产复用与首个代码仓库绑定"
      size="md"
      footer={
        <div style={{ display: "flex", justifyContent: "space-between", width: "100%", alignItems: "center" }}>
          <Button variant="ghost" size="sm" onClick={onClose}>
            稍后配置
          </Button>
          <div style={{ display: "inline-flex", gap: 8 }}>
            {step > 1 && (
              <Button variant="secondary" size="sm" onClick={() => setStep((s) => (s - 1) as 1 | 2 | 3)}>
                上一步
              </Button>
            )}
            {step < 3 ? (
              <Button variant="primary" size="sm" onClick={() => setStep((s) => (s + 1) as 1 | 2 | 3)}>
                下一步 <ArrowRight size={13} />
              </Button>
            ) : (
              <Button
                variant="primary"
                size="sm"
                disabled={creatingWs || !wsName.trim() || !wsPath.trim()}
                onClick={() => void handleCreateProject()}
              >
                <FolderPlus size={13} /> {creatingWs ? "绑定中..." : "完成并进入指挥台"}
              </Button>
            )}
          </div>
        </div>
      }
    >
      <div className="zf-onboard-steps">
        <span className={`zf-onboard-step ${step === 1 ? "is-active" : step > 1 ? "is-done" : ""}`}>
          1. 运行时体检
        </span>
        <span className={`zf-onboard-step ${step === 2 ? "is-active" : step > 2 ? "is-done" : ""}`}>
          2. 复用本机技能与 MCP
        </span>
        <span className={`zf-onboard-step ${step === 3 ? "is-active" : ""}`}>
          3. 绑定首个工程项目
        </span>
      </div>

      {step === 1 && (
        <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
            <span style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-secondary)" }}>
              ZeroFlow 直接调度本机已认证的 CLI Agent（Claude Code / Codex / OpenCode / Cursor）。
            </span>
            <Button variant="secondary" size="xs" disabled={scanningRt} onClick={() => void handleScanRuntimes()}>
              <RefreshCw size={12} className={scanningRt ? "zf-spin" : ""} /> 重新探测
            </Button>
          </div>

          {runtimeConfigs.length === 0 ? (
            <Card variant="subtle" padding="md">
              <div style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-muted)" }}>
                尚未扫描到可用运行时，请点击右上角「重新探测」或先安装 Claude Code / Codex CLI。
              </div>
            </Card>
          ) : (
            <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
              {runtimeConfigs.map((rt) => (
                <Card
                  key={rt.runtime_id}
                  variant="subtle"
                  padding="sm"
                  style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8 }}
                >
                  <div style={{ display: "flex", flexDirection: "column", gap: 3 }}>
                    <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                      <Cpu size={13} />
                      <strong style={{ fontSize: "var(--zf-text-sm)" }}>{rt.display_name}</strong>
                      <Badge
                        variant={
                          rt.status === "ready"
                            ? "ok"
                            : rt.status === "need_login"
                            ? "warn"
                            : "neutral"
                        }
                        dot
                      >
                        {rt.status === "ready"
                          ? "就绪"
                          : rt.status === "need_login"
                          ? "需登录"
                          : rt.status === "disabled"
                          ? "已禁用"
                          : "离线"}
                      </Badge>
                    </div>
                    <span className="zf-mono" style={{ fontSize: "11px", color: "var(--zf-text-muted)" }}>
                      {rt.status === "need_login"
                        ? LOGIN_HINTS[rt.runtime_id] ?? "请在终端完成 CLI 登录认证"
                        : `${rt.scan?.cli_version ?? "-"} · ${rt.scan?.models.length ?? 0} 模型`}
                    </span>
                  </div>
                  {rt.status === "ready" ? (
                    <CheckCircle2 size={16} style={{ color: "var(--zf-ok)" }} />
                  ) : (
                    <Terminal size={14} style={{ color: "var(--zf-text-faint)" }} />
                  )}
                </Card>
              ))}
            </div>
          )}

          {readyCount > 0 && (
            <div className="zf-config-hint-banner">
              <Sparkles size={13} style={{ color: "var(--zf-ok)" }} />
              <span>已就绪 {readyCount} 个运行时，可直接进入下一步！</span>
            </div>
          )}
        </div>
      )}

      {step === 2 && (
        <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
          <div style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-secondary)", lineHeight: 1.55 }}>
            自动扫描并复用你本机已配置的 MCP Servers（Claude Desktop / Cursor / Codex 配置）以及{" "}
            <code className="zf-inline-code">~/.agents/skills</code> 中的工程技能，无需重复配置。
          </div>

          <div className="zf-form-grid-2">
            <Card variant="subtle" padding="md" style={{ display: "flex", flexDirection: "column", gap: 6 }}>
              <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                <BookOpen size={14} style={{ color: "var(--zf-info)" }} />
                <strong>工程 Skills</strong>
              </div>
              <div style={{ fontSize: "20px", fontWeight: 700 }} className="zf-tabular">
                {sharedSkills.length}
              </div>
              <span style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-muted)" }}>
                内核协议 Skill 自动对全员启用
              </span>
            </Card>
            <Card variant="subtle" padding="md" style={{ display: "flex", flexDirection: "column", gap: 6 }}>
              <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                <Plug size={14} style={{ color: "var(--zf-dynamic)" }} />
                <strong>MCP 服务</strong>
              </div>
              <div style={{ fontSize: "20px", fontWeight: 700 }} className="zf-tabular">
                {sharedMcps.length}
              </div>
              <span style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-muted)" }}>
                zeroflow-core 自动强制注入
              </span>
            </Card>
          </div>

          <Button
            variant="secondary"
            size="sm"
            disabled={importingAssets}
            onClick={() => void handleImportLocalAssets()}
          >
            {importingAssets ? <RefreshCw size={13} className="zf-spin" /> : <Download size={13} />}
            {importingAssets ? "正在同步本机资产..." : "一键扫描并导入本机 Skills & MCP"}
          </Button>
        </div>
      )}

      {step === 3 && (
        <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
          <div style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-secondary)" }}>
            选择一个 Git 仓库目录作为你的首个 ZeroFlow 工程项目。ZeroFlow 会在独立宿主金库维护交付物，并为并发子任务自动分配隔离 Git Worktree。
          </div>

          <Field label="项目名称">
            <Input
              placeholder="例如：ZeroFlow"
              value={wsName}
              onChange={(e) => setWsName(e.target.value)}
            />
          </Field>
          <Field label={isRemote ? "远端仓库路径" : "本地仓库路径"}>
            <div style={{ display: "flex", gap: 8 }}>
              <Input
                className="zf-mono"
                placeholder={isRemote ? "/home/dev/repo" : "E:\\projects\\my-app"}
                value={wsPath}
                onChange={(e) => setWsPath(e.target.value)}
              />
              {!isRemote && isTauriEnv() && (
                <Button
                  variant="secondary"
                  onClick={async () => {
                    const picked = await openDialog({ directory: true, multiple: false });
                    if (typeof picked === "string") {
                      setWsPath(picked);
                      if (!wsName.trim()) {
                        const seg = picked.replace(/[\\/]+$/, "").split(/[\\/]/).pop();
                        if (seg) setWsName(seg);
                      }
                    }
                  }}
                >
                  <FolderOpen size={14} /> 浏览
                </Button>
              )}
            </div>
          </Field>
        </div>
      )}
    </Modal>
  );
}

import { useCallback, useEffect, useMemo, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import {
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  ExternalLink,
  FolderOpen,
  Laptop,
  Pencil,
  Plug,
  Plus,
  RefreshCw,
  Search,
  Server,
  Star,
  Terminal,
  Trash2,
  Wifi,
} from "lucide-react";
import { api, isTauriEnv } from "../../api";
import type {
  RemoteInventory,
  RemoteKind,
  RemoteProbeResult,
  RemoteProfile,
  RemoteProfileInput,
  RemoteTarget,
  SshConfigHost,
  WindowContext,
  WslDistroInfo,
} from "../../types";
import {
  Badge,
  Button,
  Card,
  EmptyState,
  Field,
  Input,
  Modal,
  SegmentedControl,
  toast,
} from "../ui";

interface Props {
  open: boolean;
  onClose: () => void;
  windowContext: WindowContext | null;
}

type ModalView = "list" | "form";

interface ProfileDraft {
  id: string | null;
  kind: RemoteKind;
  name: string;
  ssh_host: string;
  ssh_user: string;
  ssh_port: string;
  ssh_identity_file: string;
  ssh_proxy_jump: string;
  ssh_extra_args: string;
  wsl_distro: string;
  wsl_user: string;
  remote_binary_path: string;
  local_server_binary: string;
  remote_data_dir: string;
  default_workspace_path: string;
  bootstrap_command: string;
}

function emptyDraft(kind: RemoteKind = "ssh"): ProfileDraft {
  return {
    id: null,
    kind,
    name: "",
    ssh_host: "",
    ssh_user: "",
    ssh_port: "",
    ssh_identity_file: "",
    ssh_proxy_jump: "",
    ssh_extra_args: "",
    wsl_distro: "",
    wsl_user: "",
    remote_binary_path: "",
    local_server_binary: "",
    remote_data_dir: "",
    default_workspace_path: "",
    bootstrap_command: "",
  };
}

function profileToTarget(p: RemoteProfile): RemoteTarget {
  return {
    id: p.id,
    kind: p.kind,
    label: p.name,
    ssh_host: p.ssh_host ?? null,
    ssh_user: p.ssh_user ?? null,
    ssh_port: p.ssh_port ?? null,
    ssh_identity_file: p.ssh_identity_file ?? null,
    ssh_proxy_jump: p.ssh_proxy_jump ?? null,
    ssh_extra_args: p.ssh_extra_args ?? [],
    wsl_distro: p.wsl_distro ?? null,
    wsl_user: p.wsl_user ?? null,
    remote_binary_path: p.remote_binary_path ?? null,
    local_server_binary: p.local_server_binary ?? null,
    remote_data_dir: p.remote_data_dir ?? null,
    default_workspace_path: p.default_workspace_path ?? null,
    bootstrap_command: p.bootstrap_command ?? null,
  };
}

function sshHostToTarget(h: SshConfigHost): RemoteTarget {
  return {
    id: `ssh:${h.alias.toLowerCase()}`,
    kind: "ssh",
    label: h.alias,
    ssh_host: h.alias,
    ssh_user: null,
    ssh_port: null,
    ssh_identity_file: null,
    ssh_proxy_jump: null,
    ssh_extra_args: [],
    wsl_distro: null,
    wsl_user: null,
    remote_binary_path: null,
    local_server_binary: null,
    remote_data_dir: null,
    default_workspace_path: null,
    bootstrap_command: null,
  };
}

function wslDistroToTarget(d: WslDistroInfo): RemoteTarget {
  return {
    id: `wsl:${d.name}`,
    kind: "wsl",
    label: d.name,
    ssh_host: null,
    ssh_user: null,
    ssh_port: null,
    ssh_identity_file: null,
    ssh_proxy_jump: null,
    ssh_extra_args: [],
    wsl_distro: d.name,
    wsl_user: null,
    remote_binary_path: null,
    local_server_binary: null,
    remote_data_dir: null,
    default_workspace_path: null,
    bootstrap_command: null,
  };
}

function draftToProfileInput(d: ProfileDraft): RemoteProfileInput {
  const portNum = d.ssh_port.trim() ? Number.parseInt(d.ssh_port.trim(), 10) : null;
  const extraArgs = d.ssh_extra_args
    .split(/\s+/)
    .map((s) => s.trim())
    .filter(Boolean);
  return {
    id: d.id,
    kind: d.kind,
    name: d.name.trim() || (d.kind === "ssh" ? d.ssh_host.trim() : d.wsl_distro.trim()),
    ssh_host: d.kind === "ssh" ? d.ssh_host.trim() || null : null,
    ssh_user: d.kind === "ssh" ? d.ssh_user.trim() || null : null,
    ssh_port: d.kind === "ssh" && portNum && Number.isFinite(portNum) ? portNum : null,
    ssh_identity_file: d.kind === "ssh" ? d.ssh_identity_file.trim() || null : null,
    ssh_proxy_jump: d.kind === "ssh" ? d.ssh_proxy_jump.trim() || null : null,
    ssh_extra_args: d.kind === "ssh" ? extraArgs : [],
    wsl_distro: d.kind === "wsl" ? d.wsl_distro.trim() || null : null,
    wsl_user: d.kind === "wsl" ? d.wsl_user.trim() || null : null,
    remote_binary_path: d.remote_binary_path.trim() || null,
    local_server_binary: d.local_server_binary.trim() || null,
    remote_data_dir: d.remote_data_dir.trim() || null,
    default_workspace_path: d.default_workspace_path.trim() || null,
    bootstrap_command: d.bootstrap_command.trim() || null,
  };
}

function draftToTarget(d: ProfileDraft): RemoteTarget {
  const input = draftToProfileInput(d);
  const id =
    input.id ||
    (input.kind === "ssh"
      ? `ssh:${(input.ssh_host || input.name).toLowerCase()}`
      : `wsl:${input.wsl_distro || input.name}`);
  return {
    id,
    kind: input.kind,
    label: input.name,
    ssh_host: input.ssh_host,
    ssh_user: input.ssh_user,
    ssh_port: input.ssh_port,
    ssh_identity_file: input.ssh_identity_file,
    ssh_proxy_jump: input.ssh_proxy_jump,
    ssh_extra_args: input.ssh_extra_args,
    wsl_distro: input.wsl_distro,
    wsl_user: input.wsl_user,
    remote_binary_path: input.remote_binary_path,
    local_server_binary: input.local_server_binary,
    remote_data_dir: input.remote_data_dir,
    default_workspace_path: input.default_workspace_path,
    bootstrap_command: input.bootstrap_command,
  };
}

export function RemoteConnectModal({ open: isOpen, onClose, windowContext }: Props) {
  const [inventory, setInventory] = useState<RemoteInventory | null>(null);
  const [loading, setLoading] = useState(false);
  const [view, setView] = useState<ModalView>("list");
  const [query, setQuery] = useState("");
  const [draft, setDraft] = useState<ProfileDraft>(emptyDraft("ssh"));
  const [advancedOpen, setAdvancedOpen] = useState(false);
  const [testingId, setTestingId] = useState<string | null>(null);
  const [probeResult, setProbeResult] = useState<RemoteProbeResult | null>(null);
  const [openingId, setOpeningId] = useState<string | null>(null);

  const loadInventory = useCallback(async () => {
    setLoading(true);
    try {
      const inv = await api.remoteListTargets();
      setInventory(inv);
    } catch (e) {
      toast.err(String(e));
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    if (!isOpen) return;
    setView("list");
    setProbeResult(null);
    void loadInventory();
  }, [isOpen, loadInventory]);

  const savedById = useMemo(() => {
    const map = new Map<string, RemoteProfile>();
    for (const p of inventory?.saved_profiles ?? []) {
      map.set(p.id, p);
    }
    return map;
  }, [inventory]);

  const openTargetInNewWindow = async (target: RemoteTarget, forceNew = false) => {
    setOpeningId(target.id);
    try {
      const opened = await api.remoteOpenWindow(target, forceNew);
      toast.ok(
        opened.reused_existing
          ? `已切换到已打开的远端窗口：${target.label}`
          : `已打开新远端窗口：${target.kind.toUpperCase()} · ${target.label}`
      );
      onClose();
    } catch (e) {
      toast.err(String(e));
    } finally {
      setOpeningId(null);
    }
  };

  const handleTestTarget = async (target: RemoteTarget) => {
    setTestingId(target.id);
    setProbeResult(null);
    try {
      const res = await api.remoteTestConnection(target);
      setProbeResult(res);
      if (res.reachable && res.zf_binary) {
        toast.ok(res.message);
      } else if (res.reachable) {
        toast.warn(res.message);
      } else {
        toast.err(res.message);
      }
    } catch (e) {
      toast.err(String(e));
    } finally {
      setTestingId(null);
    }
  };

  const openEditProfile = (p: RemoteProfile) => {
    setDraft({
      id: p.id,
      kind: p.kind,
      name: p.name,
      ssh_host: p.ssh_host ?? "",
      ssh_user: p.ssh_user ?? "",
      ssh_port: p.ssh_port ? String(p.ssh_port) : "",
      ssh_identity_file: p.ssh_identity_file ?? "",
      ssh_proxy_jump: p.ssh_proxy_jump ?? "",
      ssh_extra_args: (p.ssh_extra_args ?? []).join(" "),
      wsl_distro: p.wsl_distro ?? "",
      wsl_user: p.wsl_user ?? "",
      remote_binary_path: p.remote_binary_path ?? "",
      local_server_binary: p.local_server_binary ?? "",
      remote_data_dir: p.remote_data_dir ?? "",
      default_workspace_path: p.default_workspace_path ?? "",
      bootstrap_command: p.bootstrap_command ?? "",
    });
    setAdvancedOpen(
      Boolean(
        p.remote_binary_path ||
          p.local_server_binary ||
          p.remote_data_dir ||
          p.default_workspace_path ||
          p.bootstrap_command
      )
    );
    setProbeResult(null);
    setView("form");
  };

  const openEditSshConfigHost = (h: SshConfigHost) => {
    const id = `ssh:${h.alias.toLowerCase()}`;
    const existing = savedById.get(id);
    if (existing) {
      openEditProfile(existing);
      return;
    }
    setDraft({
      ...emptyDraft("ssh"),
      id,
      name: h.alias,
      ssh_host: h.alias,
      ssh_user: h.user ?? "",
      ssh_port: h.port ? String(h.port) : "",
      ssh_identity_file: h.identity_file ?? "",
      ssh_proxy_jump: h.proxy_jump ?? "",
    });
    setAdvancedOpen(true);
    setProbeResult(null);
    setView("form");
  };

  const openEditWslDistro = (d: WslDistroInfo) => {
    const id = `wsl:${d.name}`;
    const existing = savedById.get(id);
    if (existing) {
      openEditProfile(existing);
      return;
    }
    setDraft({
      ...emptyDraft("wsl"),
      id,
      name: d.name,
      wsl_distro: d.name,
    });
    setAdvancedOpen(true);
    setProbeResult(null);
    setView("form");
  };

  const handleSaveDraft = async (connectAfter: boolean) => {
    const input = draftToProfileInput(draft);
    if (input.kind === "ssh" && !input.ssh_host) {
      toast.warn("请填写 SSH 主机地址或 ~/.ssh/config 别名");
      return;
    }
    if (input.kind === "wsl" && !input.wsl_distro) {
      toast.warn("请填写 WSL 发行版名称");
      return;
    }
    try {
      const saved = await api.remoteSaveProfile(input);
      await loadInventory();
      toast.ok(`已保存远端配置「${saved.name}」`);
      if (connectAfter) {
        await openTargetInNewWindow(profileToTarget(saved));
      } else {
        setView("list");
      }
    } catch (e) {
      toast.err(String(e));
    }
  };

  const handleDeleteProfile = async (id: string, name: string) => {
    try {
      await api.remoteDeleteProfile(id);
      await loadInventory();
      toast.ok(`已删除远端配置「${name}」`);
    } catch (e) {
      toast.err(String(e));
    }
  };

  const pickLocalFile = async (setter: (val: string) => void, title: string) => {
    if (!isTauriEnv()) return;
    const picked = await open({ directory: false, multiple: false, title });
    if (typeof picked === "string") setter(picked);
  };

  const needle = query.trim().toLowerCase();

  const savedSshProfiles = (inventory?.saved_profiles ?? []).filter((p) => {
    if (p.kind !== "ssh") return false;
    if (!needle) return true;
    return (
      p.name.toLowerCase().includes(needle) ||
      (p.ssh_host ?? "").toLowerCase().includes(needle) ||
      (p.ssh_user ?? "").toLowerCase().includes(needle)
    );
  });

  const unsavedSshConfigHosts = (inventory?.ssh_config_hosts ?? []).filter((h) => {
    if (savedById.has(`ssh:${h.alias.toLowerCase()}`)) return false;
    if (!needle) return true;
    return (
      h.alias.toLowerCase().includes(needle) ||
      (h.hostname ?? "").toLowerCase().includes(needle) ||
      (h.user ?? "").toLowerCase().includes(needle)
    );
  });

  const filteredWsl = (inventory?.wsl_distros ?? []).filter((d) => {
    if (!needle) return true;
    return d.name.toLowerCase().includes(needle);
  });

  const isRemoteWindow = windowContext?.mode === "remote";

  return (
    <Modal
      open={isOpen}
      onClose={onClose}
      size="lg"
      title={
        <span style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
          <Plug size={16} />
          <span>{view === "list" ? "远程开发 · SSH / WSL" : "配置远端主机"}</span>
        </span>
      }
      subtitle={
        view === "list"
          ? "连接后会直接打开一个全新的 ZeroFlow 窗口，该窗口全部工作空间、运行时、Agent、Skills 与 MCP 均独立运行在远端机器上。"
          : "配置 SSH 主机或 WSL 发行版的连接参数与远端 zf 服务路径。"
      }
      footer={
        view === "form" ? (
          <>
            <Button variant="ghost" onClick={() => setView("list")}>
              返回列表
            </Button>
            <Button
              variant="secondary"
              disabled={testingId !== null}
              onClick={() => void handleTestTarget(draftToTarget(draft))}
            >
              <Wifi size={13} /> {testingId ? "测试中..." : "测试连接"}
            </Button>
            <Button variant="secondary" onClick={() => void handleSaveDraft(false)}>
              仅保存
            </Button>
            <Button variant="primary" onClick={() => void handleSaveDraft(true)}>
              <ExternalLink size={13} /> 保存并打开新窗口
            </Button>
          </>
        ) : (
          <>
            {isRemoteWindow && (
              <Button
                variant="secondary"
                onClick={async () => {
                  try {
                    await api.remoteOpenLocalWindow();
                    onClose();
                  } catch (e) {
                    toast.err(String(e));
                  }
                }}
              >
                <Laptop size={13} /> 打开本地窗口
              </Button>
            )}
            <Button variant="ghost" onClick={onClose}>
              关闭
            </Button>
          </>
        )
      }
    >
      {view === "list" ? (
        <div className="zf-remote-modal">
          {/* 当前远端窗口状态条 */}
          {isRemoteWindow && windowContext?.target && (
            <Card variant="subtle" padding="sm" className="zf-remote-current-banner">
              <div style={{ display: "flex", alignItems: "center", gap: 8, minWidth: 0 }}>
                {windowContext.target.kind === "wsl" ? (
                  <Terminal size={15} />
                ) : (
                  <Server size={15} />
                )}
                <div style={{ minWidth: 0 }}>
                  <div style={{ fontSize: "var(--zf-text-sm)", fontWeight: 600 }}>
                    当前窗口运行于远端：{windowContext.target.kind.toUpperCase()} ·{" "}
                    {windowContext.target.label}
                  </div>
                  {windowContext.host_info && (
                    <div
                      className="zf-mono zf-truncate"
                      style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-muted)" }}
                    >
                      {windowContext.host_info.username}@{windowContext.host_info.hostname} ·{" "}
                      {windowContext.host_info.os}/{windowContext.host_info.arch} ·{" "}
                      {windowContext.host_info.zeroflow_home}
                    </div>
                  )}
                </div>
              </div>
              <Badge
                variant={windowContext.status.phase === "connected" ? "ok" : "warn"}
                dot
              >
                {windowContext.status.phase === "connected" ? "已连接" : windowContext.status.phase}
              </Badge>
            </Card>
          )}

          {/* 搜索与操作栏 */}
          <div style={{ display: "flex", gap: 8, alignItems: "center" }}>
            <div style={{ flex: 1 }}>
              <Input
                leftIcon={<Search size={13} />}
                placeholder="筛选 SSH 主机或 WSL 发行版..."
                value={query}
                onChange={(e) => setQuery(e.target.value)}
              />
            </div>
            <Button
              variant="secondary"
              size="sm"
              disabled={loading}
              onClick={() => void loadInventory()}
            >
              <RefreshCw size={13} className={loading ? "zf-spin" : ""} /> 刷新
            </Button>
            <Button
              variant="primary"
              size="sm"
              onClick={() => {
                setDraft(emptyDraft("ssh"));
                setAdvancedOpen(false);
                setProbeResult(null);
                setView("form");
              }}
            >
              <Plus size={13} /> 添加 SSH 主机
            </Button>
          </div>

          {probeResult && (
            <Card
              variant="subtle"
              tone={probeResult.reachable ? "ok" : "err"}
              padding="sm"
              className="zf-remote-probe-result"
            >
              <div style={{ fontSize: "var(--zf-text-xs)", fontWeight: 500 }}>
                {probeResult.message}
              </div>
            </Card>
          )}

          {/* 已打开的远端窗口 */}
          {(inventory?.open_windows.length ?? 0) > 0 && (
            <div className="zf-remote-section">
              <div className="zf-remote-section-title">
                已打开的远端窗口 ({inventory?.open_windows.length})
              </div>
              <div className="zf-remote-list">
                {inventory?.open_windows.map((w) => (
                  <Card key={w.window_label} variant="subtle" padding="sm" className="zf-remote-row">
                    <div className="zf-remote-row-main">
                      {w.target.kind === "wsl" ? <Terminal size={14} /> : <Server size={14} />}
                      <div style={{ minWidth: 0 }}>
                        <div className="zf-remote-row-title">
                          <span>{w.target.label}</span>
                          <Badge variant={w.status.phase === "connected" ? "ok" : "warn"} dot>
                            {w.status.phase === "connected" ? "已连接" : w.status.phase}
                          </Badge>
                        </div>
                        <div className="zf-remote-row-sub zf-mono">{w.window_label}</div>
                      </div>
                    </div>
                    <Button
                      variant="secondary"
                      size="xs"
                      onClick={() => {
                        void api.remoteFocusWindow(w.window_label);
                        onClose();
                      }}
                    >
                      聚焦窗口
                    </Button>
                  </Card>
                ))}
              </div>
            </div>
          )}

          {/* WSL 发行版 */}
          {inventory?.wsl_supported && (
            <div className="zf-remote-section">
              <div className="zf-remote-section-title">
                <Terminal size={13} /> WSL 发行版 ({filteredWsl.length})
              </div>
              {filteredWsl.length === 0 ? (
                <div className="zf-remote-empty-hint">未检测到可用的 WSL 发行版</div>
              ) : (
                <div className="zf-remote-list">
                  {filteredWsl.map((d) => {
                    const saved = savedById.get(`wsl:${d.name}`);
                    const target = saved ? profileToTarget(saved) : wslDistroToTarget(d);
                    const isRunning = d.state.toLowerCase() === "running";
                    return (
                      <Card key={d.name} variant="subtle" padding="sm" className="zf-remote-row">
                        <div className="zf-remote-row-main">
                          <Terminal size={15} className="zf-remote-icon-wsl" />
                          <div style={{ minWidth: 0 }}>
                            <div className="zf-remote-row-title">
                              <span>{d.name}</span>
                              <Badge variant={isRunning ? "ok" : "neutral"} dot>
                                {d.state}
                              </Badge>
                              <Badge variant="neutral" mono>
                                WSL {d.version}
                              </Badge>
                              {d.is_default && (
                                <Badge variant="accent">
                                  <Star size={10} /> 默认
                                </Badge>
                              )}
                            </div>
                            <div className="zf-remote-row-sub zf-mono">
                              wsl.exe -d {d.name}
                              {saved?.default_workspace_path
                                ? ` · ${saved.default_workspace_path}`
                                : ""}
                            </div>
                          </div>
                        </div>
                        <div className="zf-remote-row-actions">
                          <Button
                            variant="ghost"
                            size="icon"
                            title="测试 WSL 连接与 zf 服务"
                            disabled={testingId === target.id}
                            onClick={() => void handleTestTarget(target)}
                          >
                            <Wifi size={13} />
                          </Button>
                          <Button
                            variant="ghost"
                            size="icon"
                            title="配置 WSL 远端选项"
                            onClick={() => openEditWslDistro(d)}
                          >
                            <Pencil size={13} />
                          </Button>
                          <Button
                            variant="primary"
                            size="xs"
                            disabled={openingId === target.id}
                            onClick={() => void openTargetInNewWindow(target)}
                          >
                            <ExternalLink size={12} /> 新窗口打开
                          </Button>
                        </div>
                      </Card>
                    );
                  })}
                </div>
              )}
            </div>
          )}

          {/* SSH 主机（已保存 + ~/.ssh/config 自动发现） */}
          <div className="zf-remote-section">
            <div className="zf-remote-section-title">
              <Server size={13} /> SSH 主机 ({savedSshProfiles.length + unsavedSshConfigHosts.length})
            </div>

            {savedSshProfiles.length === 0 && unsavedSshConfigHosts.length === 0 ? (
              <EmptyState
                icon={<Server size={18} />}
                title="暂无 SSH 主机"
                description="可点击右上角「添加 SSH 主机」，或在 ~/.ssh/config 中配置 Host 后点击刷新自动发现。"
              />
            ) : (
              <div className="zf-remote-list">
                {savedSshProfiles.map((p) => {
                  const target = profileToTarget(p);
                  return (
                    <Card key={p.id} variant="subtle" padding="sm" className="zf-remote-row">
                      <div className="zf-remote-row-main">
                        <Server size={15} className="zf-remote-icon-ssh" />
                        <div style={{ minWidth: 0 }}>
                          <div className="zf-remote-row-title">
                            <span>{p.name}</span>
                            <Badge variant="info">已保存</Badge>
                          </div>
                          <div className="zf-remote-row-sub zf-mono">
                            {p.ssh_user ? `${p.ssh_user}@` : ""}
                            {p.ssh_host}
                            {p.ssh_port && p.ssh_port !== 22 ? `:${p.ssh_port}` : ""}
                            {p.ssh_proxy_jump ? ` · via ${p.ssh_proxy_jump}` : ""}
                          </div>
                        </div>
                      </div>
                      <div className="zf-remote-row-actions">
                        <Button
                          variant="ghost"
                          size="icon"
                          title="测试 SSH 连接"
                          disabled={testingId === target.id}
                          onClick={() => void handleTestTarget(target)}
                        >
                          <Wifi size={13} />
                        </Button>
                        <Button
                          variant="ghost"
                          size="icon"
                          title="编辑配置"
                          onClick={() => openEditProfile(p)}
                        >
                          <Pencil size={13} />
                        </Button>
                        <Button
                          variant="ghost"
                          size="icon"
                          title="删除配置"
                          onClick={() => void handleDeleteProfile(p.id, p.name)}
                        >
                          <Trash2 size={13} />
                        </Button>
                        <Button
                          variant="primary"
                          size="xs"
                          disabled={openingId === target.id}
                          onClick={() => void openTargetInNewWindow(target)}
                        >
                          <ExternalLink size={12} /> 新窗口打开
                        </Button>
                      </div>
                    </Card>
                  );
                })}

                {unsavedSshConfigHosts.map((h) => {
                  const target = sshHostToTarget(h);
                  return (
                    <Card key={h.alias} variant="subtle" padding="sm" className="zf-remote-row">
                      <div className="zf-remote-row-main">
                        <Server size={15} className="zf-remote-icon-ssh" />
                        <div style={{ minWidth: 0 }}>
                          <div className="zf-remote-row-title">
                            <span>{h.alias}</span>
                            <Badge variant="neutral" mono>
                              ~/.ssh/config
                            </Badge>
                          </div>
                          <div className="zf-remote-row-sub zf-mono">
                            {h.user ? `${h.user}@` : ""}
                            {h.hostname ?? h.alias}
                            {h.port && h.port !== 22 ? `:${h.port}` : ""}
                            {h.proxy_jump ? ` · via ${h.proxy_jump}` : ""}
                          </div>
                        </div>
                      </div>
                      <div className="zf-remote-row-actions">
                        <Button
                          variant="ghost"
                          size="icon"
                          title="测试 SSH 连接"
                          disabled={testingId === target.id}
                          onClick={() => void handleTestTarget(target)}
                        >
                          <Wifi size={13} />
                        </Button>
                        <Button
                          variant="ghost"
                          size="icon"
                          title="自定义 ZeroFlow 远端参数"
                          onClick={() => openEditSshConfigHost(h)}
                        >
                          <Pencil size={13} />
                        </Button>
                        <Button
                          variant="primary"
                          size="xs"
                          disabled={openingId === target.id}
                          onClick={() => void openTargetInNewWindow(target)}
                        >
                          <ExternalLink size={12} /> 新窗口打开
                        </Button>
                      </div>
                    </Card>
                  );
                })}
              </div>
            )}
          </div>

          {inventory?.local_remote_bins_dir && (
            <div className="zf-remote-footer-tip zf-mono">
              自动部署二进制缓存目录：{inventory.local_remote_bins_dir}（例如{" "}
              <code>zf-linux-x86_64</code>）
            </div>
          )}
        </div>
      ) : (
        /* 新增 / 编辑远端主机表单 */
        <div className="zf-remote-form">
          <Field label="连接类型">
            <SegmentedControl<RemoteKind>
              fullWidth
              value={draft.kind}
              onChange={(kind) => setDraft((prev) => ({ ...prev, kind }))}
              options={[
                { value: "ssh", label: "SSH 远程主机", icon: <Server size={13} /> },
                { value: "wsl", label: "WSL 发行版", icon: <Terminal size={13} /> },
              ]}
            />
          </Field>

          <Field label="显示名称">
            <Input
              placeholder={draft.kind === "ssh" ? "例如：prod-dev" : "例如：Arch"}
              value={draft.name}
              onChange={(e) => setDraft((prev) => ({ ...prev, name: e.target.value }))}
            />
          </Field>

          {draft.kind === "ssh" ? (
            <>
              <div className="zf-form-grid-2">
                <Field label="主机地址 / SSH Config 别名">
                  <Input
                    className="zf-mono"
                    placeholder="10.0.0.42 或 my-dev-host"
                    value={draft.ssh_host}
                    onChange={(e) => setDraft((prev) => ({ ...prev, ssh_host: e.target.value }))}
                  />
                </Field>
                <Field label="用户名（可选）">
                  <Input
                    className="zf-mono"
                    placeholder="留空沿用 ~/.ssh/config"
                    value={draft.ssh_user}
                    onChange={(e) => setDraft((prev) => ({ ...prev, ssh_user: e.target.value }))}
                  />
                </Field>
              </div>

              <div className="zf-form-grid-2">
                <Field label="端口（可选）">
                  <Input
                    className="zf-mono"
                    placeholder="22"
                    value={draft.ssh_port}
                    onChange={(e) => setDraft((prev) => ({ ...prev, ssh_port: e.target.value }))}
                  />
                </Field>
                <Field label="ProxyJump 跳板机（可选）">
                  <Input
                    className="zf-mono"
                    placeholder="bastion-host"
                    value={draft.ssh_proxy_jump}
                    onChange={(e) =>
                      setDraft((prev) => ({ ...prev, ssh_proxy_jump: e.target.value }))
                    }
                  />
                </Field>
              </div>

              <Field label="私钥文件 IdentityFile（可选）">
                <div style={{ display: "flex", gap: 8 }}>
                  <Input
                    className="zf-mono"
                    placeholder="~/.ssh/id_ed25519"
                    value={draft.ssh_identity_file}
                    onChange={(e) =>
                      setDraft((prev) => ({ ...prev, ssh_identity_file: e.target.value }))
                    }
                  />
                  <Button
                    variant="secondary"
                    onClick={() =>
                      void pickLocalFile(
                        (v) => setDraft((prev) => ({ ...prev, ssh_identity_file: v })),
                        "选择 SSH 私钥文件"
                      )
                    }
                  >
                    <FolderOpen size={14} /> 浏览
                  </Button>
                </div>
              </Field>

              <Field label="额外 SSH 参数（可选）">
                <Input
                  className="zf-mono"
                  placeholder="空格分隔，例如：-o ForwardAgent=yes"
                  value={draft.ssh_extra_args}
                  onChange={(e) =>
                    setDraft((prev) => ({ ...prev, ssh_extra_args: e.target.value }))
                  }
                />
              </Field>
            </>
          ) : (
            <div className="zf-form-grid-2">
              <Field label="WSL 发行版名称">
                <Input
                  className="zf-mono"
                  placeholder="Ubuntu-24.04 / Arch"
                  value={draft.wsl_distro}
                  onChange={(e) => setDraft((prev) => ({ ...prev, wsl_distro: e.target.value }))}
                />
              </Field>
              <Field label="Linux 用户名（可选）">
                <Input
                  className="zf-mono"
                  placeholder="留空使用发行版默认用户"
                  value={draft.wsl_user}
                  onChange={(e) => setDraft((prev) => ({ ...prev, wsl_user: e.target.value }))}
                />
              </Field>
            </div>
          )}

          <button
            type="button"
            className="zf-remote-advanced-toggle"
            onClick={() => setAdvancedOpen((prev) => !prev)}
          >
            {advancedOpen ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
            <span>高级 · 远端 ZeroFlow 服务与初始目录</span>
          </button>

          {advancedOpen && (
            <Card variant="subtle" padding="sm" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
              <Field
                label="远端 zf 可执行路径（可选）"
                hint="留空时自动检测 ~/.zeroflow-server/bin/zf、~/.cargo/bin/zf 及远端 PATH"
              >
                <Input
                  className="zf-mono"
                  placeholder="/home/user/.zeroflow-server/bin/zf"
                  value={draft.remote_binary_path}
                  onChange={(e) =>
                    setDraft((prev) => ({ ...prev, remote_binary_path: e.target.value }))
                  }
                />
              </Field>

              <Field
                label="本机预编译远端 zf 二进制（可选，缺失时自动上传）"
                hint="当远端尚未安装 zf 时，将自动通过 SSH/WSL 流式推送至 ~/.zeroflow-server/bin/zf"
              >
                <div style={{ display: "flex", gap: 8 }}>
                  <Input
                    className="zf-mono"
                    placeholder="选择对应远端平台的 zf 二进制文件..."
                    value={draft.local_server_binary}
                    onChange={(e) =>
                      setDraft((prev) => ({ ...prev, local_server_binary: e.target.value }))
                    }
                  />
                  <Button
                    variant="secondary"
                    onClick={() =>
                      void pickLocalFile(
                        (v) => setDraft((prev) => ({ ...prev, local_server_binary: v })),
                        "选择要推送到远端的 zf 二进制"
                      )
                    }
                  >
                    <FolderOpen size={14} /> 浏览
                  </Button>
                </div>
              </Field>

              <div className="zf-form-grid-2">
                <Field label="远端 ZEROFLOW_HOME（可选）">
                  <Input
                    className="zf-mono"
                    placeholder="默认 ~/.zeroflow"
                    value={draft.remote_data_dir}
                    onChange={(e) =>
                      setDraft((prev) => ({ ...prev, remote_data_dir: e.target.value }))
                    }
                  />
                </Field>
                <Field label="连接后自动打开远端项目路径（可选）">
                  <Input
                    className="zf-mono"
                    placeholder="/home/user/projects/app"
                    value={draft.default_workspace_path}
                    onChange={(e) =>
                      setDraft((prev) => ({ ...prev, default_workspace_path: e.target.value }))
                    }
                  />
                </Field>
              </div>

              <Field label="自定义远端初始化/安装命令（可选）">
                <Input
                  className="zf-mono"
                  placeholder="远端缺少 zf 时自动执行的 shell 命令"
                  value={draft.bootstrap_command}
                  onChange={(e) =>
                    setDraft((prev) => ({ ...prev, bootstrap_command: e.target.value }))
                  }
                />
              </Field>
            </Card>
          )}

          {probeResult && (
            <Card
              variant="subtle"
              tone={probeResult.reachable ? "ok" : "err"}
              padding="sm"
              className="zf-remote-probe-result"
            >
              <div style={{ display: "flex", alignItems: "center", gap: 6, fontSize: "var(--zf-text-xs)" }}>
                {probeResult.reachable && <CheckCircle2 size={13} />}
                <span>{probeResult.message}</span>
              </div>
            </Card>
          )}
        </div>
      )}
    </Modal>
  );
}

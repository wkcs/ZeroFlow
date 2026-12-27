import { useEffect, useRef, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import {
  AlertTriangle,
  CheckCircle2,
  Download,
  FolderOpen,
  Loader2,
  RefreshCw,
  Server,
  Terminal,
  Upload,
  X,
} from "lucide-react";
import { api, isTauriEnv } from "../../api";
import type { RemoteConnectionPhase, RemoteConnectionStatus, RemoteTarget } from "../../types";
import { Badge, Button, Card, Field, Input, toast } from "../ui";

interface Props {
  target: RemoteTarget;
  status: RemoteConnectionStatus;
  onStatusUpdated: (next: RemoteConnectionStatus) => void;
  onCloseWindow: () => void;
}

const STEPS: Array<{
  id: string;
  label: string;
  phases: RemoteConnectionPhase[];
}> = [
  { id: "probe", label: "探测远端环境", phases: ["connecting", "probing", "reconnecting"] },
  { id: "deploy", label: "定位 / 部署 zf", phases: ["deploying"] },
  { id: "start", label: "启动远端服务", phases: ["starting"] },
  { id: "ready", label: "加载远端资源", phases: ["connected"] },
];

function stepIndexForPhase(phase: RemoteConnectionPhase): number {
  switch (phase) {
    case "connecting":
    case "probing":
    case "reconnecting":
      return 0;
    case "deploying":
      return 1;
    case "starting":
      return 2;
    case "connected":
      return 3;
    default:
      return -1;
  }
}

export function RemoteConnectionOverlay({
  target,
  status,
  onStatusUpdated,
  onCloseWindow,
}: Props) {
  const [busy, setBusy] = useState(false);
  const [remoteBinPath, setRemoteBinPath] = useState(target.remote_binary_path ?? "");
  const [localBinPath, setLocalBinPath] = useState(target.local_server_binary ?? "");
  const [bootstrapCmd, setBootstrapCmd] = useState(target.bootstrap_command ?? "");
  const logsRef = useRef<HTMLPreElement | null>(null);

  useEffect(() => {
    const el = logsRef.current;
    if (el) {
      el.scrollTop = el.scrollHeight;
    }
  }, [status.logs.length]);

  const isFailed = status.phase === "error" || status.phase === "disconnected";
  const isMissingBinary = status.error_code === "SERVER_BINARY_MISSING";
  const activeStep = stepIndexForPhase(status.phase);
  const isWsl = target.kind === "wsl";

  const handleAutoInstallWithRustup = async () => {
    setBusy(true);
    try {
      const next = await api.remoteUpdateAndRetry({
        allowRustupInstall: true,
      });
      onStatusUpdated(next);
    } catch (e) {
      toast.err(String(e));
    } finally {
      setBusy(false);
    }
  };

  const handleReconnect = async () => {
    setBusy(true);
    try {
      const next = await api.remoteReconnect();
      onStatusUpdated(next);
    } catch (e) {
      toast.err(String(e));
    } finally {
      setBusy(false);
    }
  };

  const handleUpdateAndRetry = async () => {
    setBusy(true);
    try {
      const next = await api.remoteUpdateAndRetry({
        remoteBinaryPath: remoteBinPath.trim() || null,
        localServerBinary: localBinPath.trim() || null,
        bootstrapCommand: bootstrapCmd.trim() || null,
      });
      onStatusUpdated(next);
    } catch (e) {
      toast.err(String(e));
    } finally {
      setBusy(false);
    }
  };

  const handlePickLocalBin = async () => {
    if (!isTauriEnv()) return;
    const picked = await open({
      directory: false,
      multiple: false,
      title: `选择对应 ${status.detected_os ?? "linux"}/${status.detected_arch ?? "x86_64"} 的 zf 二进制`,
    });
    if (typeof picked === "string") {
      setLocalBinPath(picked);
    }
  };

  return (
    <div className="zf-remote-overlay">
      <Card className="zf-remote-overlay-card" padding="lg">
        <div className="zf-remote-overlay-head">
          <div className="zf-remote-overlay-title-row">
            <span className={`zf-remote-icon-chip ${isWsl ? "is-wsl" : "is-ssh"}`}>
              {isWsl ? <Terminal size={18} /> : <Server size={18} />}
            </span>
            <div>
              <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                <h2 className="zf-remote-overlay-title">
                  {isWsl ? `WSL: ${target.label}` : `SSH: ${target.label}`}
                </h2>
                <Badge
                  variant={isFailed ? "err" : "info"}
                  dot={!isFailed}
                  pulse={!isFailed}
                >
                  {isFailed
                    ? status.phase === "disconnected"
                      ? "连接已断开"
                      : "连接失败"
                    : "正在连接"}
                </Badge>
              </div>
              <div className="zf-mono zf-remote-overlay-sub">
                {target.kind === "ssh"
                  ? `${target.ssh_user ? `${target.ssh_user}@` : ""}${target.ssh_host ?? target.label}${
                      target.ssh_port && target.ssh_port !== 22 ? `:${target.ssh_port}` : ""
                    }`
                  : `wsl.exe -d ${target.wsl_distro ?? target.label}`}
                {status.detected_os && status.detected_arch
                  ? ` · ${status.detected_os}/${status.detected_arch}`
                  : ""}
              </div>
            </div>
          </div>
        </div>

        {/* 4 阶段连接进度条 */}
        {!isFailed && (
          <div className="zf-remote-steps">
            {STEPS.map((st, idx) => {
              const done = activeStep > idx;
              const current = activeStep === idx;
              return (
                <div
                  key={st.id}
                  className={`zf-remote-step ${done ? "is-done" : ""} ${current ? "is-current" : ""}`.trim()}
                >
                  {done ? (
                    <CheckCircle2 size={14} />
                  ) : current ? (
                    <Loader2 size={14} className="zf-spin" />
                  ) : (
                    <span className="zf-remote-step-num">{idx + 1}</span>
                  )}
                  <span>{st.label}</span>
                </div>
              );
            })}
          </div>
        )}

        <Card
          variant="subtle"
          tone={isFailed ? "err" : "neutral"}
          padding="sm"
          radius="md"
          className={`zf-remote-status-box ${isFailed ? "is-err" : ""}`.trim()}
        >
          {isFailed ? (
            <AlertTriangle size={15} style={{ flexShrink: 0, marginTop: 1 }} />
          ) : (
            <Loader2 size={15} className="zf-spin" style={{ flexShrink: 0, marginTop: 1 }} />
          )}
          <span>{status.message}</span>
        </Card>

        {/* 远端缺少 zf 服务二进制时提供自动安装 / 手动指定修复面板 */}
        {isMissingBinary && (
          <Card variant="subtle" padding="md" className="zf-remote-fix-card">
            <div style={{ fontSize: "var(--zf-text-sm)", fontWeight: 600 }}>
              自动安装或部署远端 ZeroFlow 服务（{status.detected_os ?? "linux"}/
              {status.detected_arch ?? "x86_64"}）
            </div>
            <div style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-muted)" }}>
              远端窗口完全运行在远端主机上，需要远端具备支持{" "}
              <code className="zf-inline-code">zf serve --stdio</code> 的{" "}
              <code className="zf-inline-code">zf</code> 可执行文件。
            </div>

            {status.can_auto_install_rust && (
              <div
                style={{
                  display: "flex",
                  alignItems: "center",
                  justifyContent: "space-between",
                  gap: 10,
                  padding: "10px 12px",
                  borderRadius: "var(--zf-radius-md)",
                  border: "1px solid var(--zf-info-border)",
                  background: "var(--zf-info-soft)",
                }}
              >
                <div style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-info-fg)" }}>
                  检测到远端未安装 Cargo，但具备 curl/tar，可自动在远端安装 minimal Rust 工具链并编译安装 zf（完成后自动缓存至本机供后续秒传）。
                </div>
                <Button
                  variant="primary"
                  size="sm"
                  disabled={busy}
                  onClick={() => void handleAutoInstallWithRustup()}
                >
                  <Download size={13} /> 自动安装
                </Button>
              </div>
            )}

            <Field
              label="方式 1：选择本机预编译的远端 zf 二进制自动上传"
              hint={
                status.expected_local_binary_path
                  ? `也可将二进制放入 ${status.expected_local_binary_path} 实现后续免配置自动部署`
                  : undefined
              }
            >
              <div style={{ display: "flex", gap: 8 }}>
                <Input
                  className="zf-mono"
                  placeholder="选择本地编译好的 Linux/macOS zf 二进制..."
                  value={localBinPath}
                  onChange={(e) => setLocalBinPath(e.target.value)}
                />
                <Button variant="secondary" onClick={() => void handlePickLocalBin()}>
                  <FolderOpen size={14} /> 浏览
                </Button>
              </div>
            </Field>

            <Field label="方式 2：指定远端主机上已安装的 zf 路径">
              <Input
                className="zf-mono"
                placeholder="/home/user/.cargo/bin/zf"
                value={remoteBinPath}
                onChange={(e) => setRemoteBinPath(e.target.value)}
              />
            </Field>

            <Field label="方式 3：执行自定义远端安装命令（可选）">
              <Input
                className="zf-mono"
                placeholder="例如：cargo install --path ~/ZeroFlow/crates/zf-cli"
                value={bootstrapCmd}
                onChange={(e) => setBootstrapCmd(e.target.value)}
              />
            </Field>

            <div style={{ display: "flex", justifyContent: "flex-end" }}>
              <Button
                variant="primary"
                size="sm"
                disabled={busy}
                onClick={() => void handleUpdateAndRetry()}
              >
                <Upload size={13} /> 应用并重试连接
              </Button>
            </div>
          </Card>
        )}

        {/* 实时连接诊断日志 */}
        <div className="zf-remote-logs-wrap">
          <div className="zf-remote-logs-header">连接与自动安装日志</div>
          <pre ref={logsRef} className="zf-remote-logs-body zf-mono">
            {status.logs.length > 0 ? status.logs.join("\n") : "等待远端输出..."}
          </pre>
        </div>

        <div className="zf-remote-overlay-actions">
          <Button variant="ghost" size="sm" onClick={onCloseWindow}>
            <X size={14} /> 关闭窗口
          </Button>
          {isFailed && (
            <Button
              variant="primary"
              size="sm"
              disabled={busy}
              onClick={() => void handleReconnect()}
            >
              <RefreshCw size={14} className={busy ? "zf-spin" : ""} /> 重新连接
            </Button>
          )}
        </div>
      </Card>
    </div>
  );
}

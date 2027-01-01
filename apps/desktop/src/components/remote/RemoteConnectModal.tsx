import { useEffect, useState } from "react";
import {
  AlertCircle,
  CheckCircle2,
  KeyRound,
  Plug,
  Settings2,
  Wifi,
  XCircle,
} from "lucide-react";
import { api } from "../../api";
import { connectHost, refreshHostInventory } from "../../stores/hostStore";
import {
  LOCAL_PROTOCOL_VERSION,
  type HostConfigInput,
  type HostId,
  type RemoteProbeResult,
} from "../../types";
import {
  Button,
  Field,
  Input,
  Modal,
  NoticeBanner,
  SegmentedControl,
  Textarea,
  toast,
} from "../ui";

export interface RemoteConnectModalProps {
  open: boolean;
  onClose: () => void;
  /** 打开完整设置弹窗并定位至「远程与主机」分区。 */
  onManageHosts?: () => void;
  /** 主机保存并触发连接后的回调。 */
  onConnectedHost?: (hostId: HostId) => void;
}

type QuickConnectMode = "ssh" | "pair";

function validateOptionalSshPort(raw: string): number | null | "invalid" {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  if (!/^\d+$/.test(trimmed)) return "invalid";
  const num = Number(trimmed);
  if (!Number.isInteger(num) || num < 1 || num > 65535) return "invalid";
  return num;
}

/**
 * 单窗口快捷添加远程主机弹窗：
 * - 支持「SSH 主机」与「粘贴配对码」双模式快速接入；
 * - 完整生命周期管理（WSL、升级回滚、守护进程运维、被控端配对中心）统一收敛至 SettingsModal("remote")；
 * - 彻底移除已废弃的多窗口 `remote_open_window` 与旧 `remote_*` API 依赖。
 */
export function RemoteConnectModal({
  open,
  onClose,
  onManageHosts,
  onConnectedHost,
}: RemoteConnectModalProps) {
  const [mode, setMode] = useState<QuickConnectMode>("ssh");
  const [name, setName] = useState("");
  const [sshHost, setSshHost] = useState("");
  const [sshUser, setSshUser] = useState("");
  const [sshPort, setSshPort] = useState("");
  const [pairUri, setPairUri] = useState("");
  const [pairName, setPairName] = useState("");
  const [testing, setTesting] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const [probeResult, setProbeResult] = useState<RemoteProbeResult | null>(null);
  const [inlineError, setInlineError] = useState<string | null>(null);

  useEffect(() => {
    if (!open) return;
    setProbeResult(null);
    setInlineError(null);
  }, [open, mode]);

  const buildSshInput = (): HostConfigInput | null => {
    const hostVal = sshHost.trim();
    if (!hostVal) {
      setInlineError("请填写 SSH 主机地址或 ~/.ssh/config 别名");
      return null;
    }
    const parsedPort = validateOptionalSshPort(sshPort);
    if (parsedPort === "invalid") {
      setInlineError("SSH 端口须为 1–65535 之间的整数");
      return null;
    }
    return {
      kind: "ssh",
      name: name.trim() || hostVal,
      ssh_host: hostVal,
      ssh_user: sshUser.trim() || null,
      ssh_port: parsedPort,
    };
  };

  const handleTestSsh = async () => {
    const input = buildSshInput();
    if (!input) return;
    setInlineError(null);
    setProbeResult(null);
    setTesting(true);
    try {
      const res = await api.hosts.testConnection(input);
      setProbeResult(res);
    } catch (e) {
      setInlineError(String(e));
    } finally {
      setTesting(false);
    }
  };

  const handleSubmitSsh = async () => {
    const input = buildSshInput();
    if (!input) return;
    setInlineError(null);
    setSubmitting(true);
    try {
      const saved = await api.hosts.saveSsh(input);
      await refreshHostInventory();
      const status = await connectHost(saved.id);
      if (status.phase === "connected") {
        toast.ok(`已连接「${saved.name}」`);
      } else if (status.phase === "error") {
        toast.warn(status.message || `「${saved.name}」连接异常`);
      } else {
        toast.info(status.message || `已保存「${saved.name}」，正在连接`);
      }
      setName("");
      setSshHost("");
      setSshUser("");
      setSshPort("");
      onConnectedHost?.(saved.id);
      onClose();
    } catch (e) {
      setInlineError(String(e));
    } finally {
      setSubmitting(false);
    }
  };

  const handleSubmitPair = async () => {
    const uri = pairUri.trim();
    if (!uri) {
      setInlineError("请粘贴被控端生成的配对 URI（zf://pair?…）");
      return;
    }
    setInlineError(null);
    setSubmitting(true);
    try {
      const saved = await api.hosts.pairAdd(uri, pairName.trim() || null);
      await refreshHostInventory();
      const status = await connectHost(saved.id);
      if (status.phase === "connected") {
        toast.ok(`已配对并连接「${saved.name}」`);
      } else if (status.phase === "error") {
        toast.warn(status.message || `配对主机「${saved.name}」连接异常`);
      } else {
        toast.info(status.message || `已保存配对主机「${saved.name}」，正在连接`);
      }
      setPairUri("");
      setPairName("");
      onConnectedHost?.(saved.id);
      onClose();
    } catch (e) {
      setInlineError(String(e));
    } finally {
      setSubmitting(false);
    }
  };

  const probeTone: "ok" | "warn" | "err" = probeResult
    ? !probeResult.reachable
      ? "err"
      : probeResult.zf_binary && probeResult.supports_attach && probeResult.zf_protocol === LOCAL_PROTOCOL_VERSION
        ? "ok"
        : "warn"
    : "warn";

  return (
    <Modal
      open={open}
      onClose={onClose}
      size="md"
      title="添加远端主机"
      footer={
        <div className="zf-modal-footer-split">
          {onManageHosts ? (
            <Button
              variant="ghost"
              size="sm"
              onClick={() => {
                onClose();
                onManageHosts();
              }}
            >
              <Settings2 size={13} strokeWidth={1.5} /> 管理主机与配对…
            </Button>
          ) : (
            <span />
          )}

          <div className="zf-modal-footer-actions">
            <Button variant="ghost" onClick={onClose}>
              取消
            </Button>
            {mode === "ssh" && (
              <Button
                variant="secondary"
                disabled={testing || submitting}
                onClick={() => void handleTestSsh()}
              >
                <Wifi size={13} strokeWidth={1.5} /> {testing ? "测试中…" : "测试连接"}
              </Button>
            )}
            <Button
              variant="primary"
              disabled={submitting || testing}
              onClick={() =>
                void (mode === "ssh" ? handleSubmitSsh() : handleSubmitPair())
              }
            >
              {mode === "ssh" ? (
                <Plug size={13} strokeWidth={1.5} />
              ) : (
                <KeyRound size={13} strokeWidth={1.5} />
              )}
              {submitting
                ? "连接中…"
                : mode === "ssh"
                  ? "保存并连接"
                  : "配对并连接"}
            </Button>
          </div>
        </div>
      }
    >
      <div className="zf-remote-quick-form">
        <SegmentedControl<QuickConnectMode>
          fullWidth
          value={mode}
          onChange={setMode}
          options={[
            { value: "ssh", label: "SSH 主机" },
            { value: "pair", label: "粘贴配对码" },
          ]}
        />

        {mode === "ssh" ? (
          <>
            <Field label="SSH 主机或别名" hint="支持 ~/.ssh/config 中的 Host 别名">
              <Input
                className="zf-mono"
                placeholder="主机名或 IP"
                value={sshHost}
                onChange={(e) => {
                  setSshHost(e.target.value);
                  if (inlineError) setInlineError(null);
                }}
              />
            </Field>
            <div className="zf-form-grid-2">
              <Field label="用户名" hint="可选">
                <Input
                  className="zf-mono"
                  placeholder="ubuntu"
                  value={sshUser}
                  onChange={(e) => setSshUser(e.target.value)}
                />
              </Field>
              <Field label="端口" hint="默认 22">
                <Input
                  className="zf-mono zf-tabular"
                  placeholder="22"
                  value={sshPort}
                  onChange={(e) => {
                    setSshPort(e.target.value);
                    if (inlineError) setInlineError(null);
                  }}
                />
              </Field>
            </div>
            <Field label="显示名称" hint="可选，默认同主机地址">
              <Input
                placeholder="研发构建机"
                value={name}
                onChange={(e) => setName(e.target.value)}
              />
            </Field>
          </>
        ) : (
          <>
            <Field label="配对 URI" hint="在目标电脑「设置 → 远程与主机」中生成">
              <Textarea
                rows={3}
                className="zf-mono"
                placeholder="zf://pair?..."
                value={pairUri}
                onChange={(e) => {
                  setPairUri(e.target.value);
                  if (inlineError) setInlineError(null);
                }}
              />
            </Field>
            <Field label="自定义名称" hint="可选，覆盖目标电脑默认名称">
              <Input
                placeholder="办公室 Mac Studio"
                value={pairName}
                onChange={(e) => setPairName(e.target.value)}
              />
            </Field>
          </>
        )}

        {probeResult && (
          <NoticeBanner
            tone={probeTone}
            icon={
              probeTone === "ok" ? (
                <CheckCircle2 size={14} strokeWidth={1.5} />
              ) : probeTone === "warn" ? (
                <AlertCircle size={14} strokeWidth={1.5} />
              ) : (
                <XCircle size={14} strokeWidth={1.5} />
              )
            }
          >
            {probeResult.message}
          </NoticeBanner>
        )}

        {inlineError && (
          <NoticeBanner tone="err" icon={<XCircle size={14} strokeWidth={1.5} />}>
            {inlineError}
          </NoticeBanner>
        )}
      </div>
    </Modal>
  );
}

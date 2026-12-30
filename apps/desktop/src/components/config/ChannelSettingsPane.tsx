import { useCallback, useEffect, useState } from "react";
import {
  Check,
  Link2,
  Plug,
  Plus,
  RefreshCw,
  ShieldCheck,
  Trash2,
  Unplug,
  X,
} from "lucide-react";
import { api } from "../../api";
import {
  Badge,
  Button,
  EmptyState,
  Field,
  Input,
  Modal,
  Panel,
  PanelBody,
  PanelHeader,
  Select,
  toast,
  type BadgeVariant,
} from "../ui";
import type { ChannelAccountRecord, ChannelPairingRecord } from "../../types";

/**
 * 设置页「IM 通道与配对」独立圆角卡片页：
 * 管理多个独立飞书机器人账号（各自独立 WS 长连接）与陌生私聊配对审批。
 */
export function ChannelSettingsPane() {
  const [accounts, setAccounts] = useState<ChannelAccountRecord[]>([]);
  const [pairings, setPairings] = useState<ChannelPairingRecord[]>([]);
  const [loading, setLoading] = useState(false);
  const [busyId, setBusyId] = useState<string | null>(null);
  const [modalOpen, setModalOpen] = useState(false);

  const [formId, setFormId] = useState("");
  const [formName, setFormName] = useState("");
  const [formRegion, setFormRegion] = useState("feishu");
  const [formAppId, setFormAppId] = useState("");
  const [formSecretRef, setFormSecretRef] = useState("env:FEISHU_SECRET_");

  const loadAll = useCallback(async () => {
    setLoading(true);
    try {
      const [accs, pairs] = await Promise.all([
        api.listChannelAccounts(),
        api.listChannelPairings(false),
      ]);
      setAccounts(accs);
      setPairings(pairs);
    } catch (e) {
      toast.err(`加载 IM 通道失败：${String(e)}`);
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void loadAll();
  }, [loadAll]);

  const handleSaveAccount = async () => {
    if (!formId.trim() || !formAppId.trim() || !formSecretRef.trim()) {
      toast.err("请填写账号 ID、App ID 与密钥引用");
      return;
    }
    setBusyId("__save__");
    try {
      await api.upsertChannelAccount({
        id: formId.trim(),
        kind: "feishu",
        display_name: formName.trim() || formId.trim(),
        region: formRegion,
        transport: "websocket",
        app_id: formAppId.trim(),
        secret_ref: formSecretRef.trim(),
        enabled: true,
      });
      toast.ok("已保存飞书机器人账号");
      setModalOpen(false);
      setFormId("");
      setFormName("");
      setFormAppId("");
      setFormSecretRef("env:FEISHU_SECRET_");
      await loadAll();
    } catch (e) {
      toast.err(`保存失败：${String(e)}`);
    } finally {
      setBusyId(null);
    }
  };

  const handleTest = async (id: string) => {
    setBusyId(id);
    try {
      const res = await api.testChannelAccount(id);
      toast.ok(`探测成功（open_id: ${res.bot_external_id || "未知"}）`);
      await loadAll();
    } catch (e) {
      toast.err(`探测失败：${String(e)}`);
      await loadAll();
    } finally {
      setBusyId(null);
    }
  };

  const handleConnectToggle = async (acc: ChannelAccountRecord) => {
    setBusyId(acc.id);
    try {
      if (acc.status === "connected") {
        await api.disconnectChannelAccount(acc.id);
        toast.ok(`已断开「${acc.display_name}」`);
      } else {
        await api.connectChannelAccount(acc.id);
        toast.ok(`已建立长连接「${acc.display_name}」`);
      }
      await loadAll();
    } catch (e) {
      toast.err(`操作失败：${String(e)}`);
      await loadAll();
    } finally {
      setBusyId(null);
    }
  };

  const handleRemove = async (acc: ChannelAccountRecord) => {
    setBusyId(acc.id);
    try {
      await api.removeChannelAccount(acc.id);
      toast.ok(`已移除账号「${acc.display_name}」`);
      await loadAll();
    } catch (e) {
      toast.err(`移除失败：${String(e)}`);
    } finally {
      setBusyId(null);
    }
  };

  const handlePairing = async (code: string, approve: boolean) => {
    setBusyId(code);
    try {
      if (approve) {
        await api.approveChannelPairing(code);
        toast.ok(`已批准配对码 ${code}`);
      } else {
        await api.rejectChannelPairing(code);
        toast.ok(`已拒绝配对码 ${code}`);
      }
      await loadAll();
    } catch (e) {
      toast.err(`处理配对失败：${String(e)}`);
    } finally {
      setBusyId(null);
    }
  };

  const statusVariant = (status: string): BadgeVariant => {
    if (status === "connected" || status === "approved") return "ok";
    if (status === "ready" || status === "pending") return "warn";
    if (status === "error" || status === "rejected") return "err";
    return "neutral";
  };

  const statusLabel = (status: string) => {
    switch (status) {
      case "connected":
        return "已连接";
      case "ready":
        return "凭据就绪";
      case "error":
        return "异常";
      case "pending":
        return "待审批";
      case "approved":
        return "已批准";
      case "rejected":
        return "已拒绝";
      default:
        return "未连接";
    }
  };

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: "var(--zf-gap)" }}>
      <Panel>
        <PanelHeader
          title="IM 通道账号（多飞书机器人长连接）"
          actions={
            <div style={{ display: "inline-flex", gap: 8 }}>
              <Button variant="ghost" size="sm" onClick={() => void loadAll()} disabled={loading}>
                <RefreshCw size={13} strokeWidth={1.5} /> 刷新
              </Button>
              <Button variant="primary" size="sm" onClick={() => setModalOpen(true)}>
                <Plus size={13} strokeWidth={1.5} /> 添加飞书机器人
              </Button>
            </div>
          }
        />
        <PanelBody style={{ gap: 8 }}>
          <div style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-muted)" }}>
            每个账号对应独立的飞书 / Lark 自建应用与 WebSocket 长连接，可分别绑定到不同的自定义助手。仅单向事件推送或对接外部 Webhook 请前往「运维台 → 出站 Webhook」。
          </div>
          {accounts.length === 0 ? (
            <EmptyState
              icon={<Link2 size={20} strokeWidth={1.5} />}
              title="尚未配置飞书机器人账号"
              description="添加飞书自建应用（App ID + 环境变量密钥引用）后，即可将其绑定到任意助手并启用双向消息与审批卡片。"
              action={
                <Button variant="secondary" size="sm" onClick={() => setModalOpen(true)}>
                  <Plus size={13} strokeWidth={1.5} /> 添加第一个账号
                </Button>
              }
            />
          ) : (
            accounts.map((acc) => (
              <div
                key={acc.id}
                style={{
                  display: "flex",
                  alignItems: "center",
                  justifyContent: "space-between",
                  gap: 12,
                  padding: "12px 16px",
                  borderRadius: "var(--zf-radius-md)",
                  border: "1px solid var(--zf-border-subtle)",
                  background: "var(--zf-bg-canvas)",
                }}
              >
                <div style={{ minWidth: 0, display: "flex", flexDirection: "column", gap: 4 }}>
                  <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                    <span
                      style={{
                        fontSize: "var(--zf-text-sm)",
                        fontWeight: 600,
                        color: "var(--zf-text-primary)",
                      }}
                    >
                      {acc.display_name}
                    </span>
                    <Badge variant={statusVariant(acc.status)}>{statusLabel(acc.status)}</Badge>
                    <Badge variant="neutral">{acc.region === "lark" ? "Lark 国际" : "飞书"}</Badge>
                  </div>
                  <div
                    className="zf-tabular"
                    style={{
                      fontSize: "var(--zf-text-xs)",
                      color: "var(--zf-text-muted)",
                      fontFamily: "var(--zf-font-mono)",
                    }}
                  >
                    {acc.id} · app_id={acc.app_id}
                    {acc.bot_external_id ? ` · open_id=${acc.bot_external_id}` : ""}
                  </div>
                  {acc.last_error && (
                    <div
                      style={{
                        fontSize: "var(--zf-text-xs)",
                        color: "var(--zf-err)",
                      }}
                    >
                      {acc.last_error}
                    </div>
                  )}
                </div>

                <div style={{ display: "inline-flex", alignItems: "center", gap: 6, flexShrink: 0 }}>
                  <Button
                    variant="secondary"
                    size="sm"
                    disabled={busyId === acc.id}
                    onClick={() => void handleTest(acc.id)}
                  >
                    <ShieldCheck size={13} strokeWidth={1.5} /> 探测
                  </Button>
                  <Button
                    variant={acc.status === "connected" ? "secondary" : "primary"}
                    size="sm"
                    disabled={busyId === acc.id}
                    onClick={() => void handleConnectToggle(acc)}
                  >
                    {acc.status === "connected" ? (
                      <>
                        <Unplug size={13} strokeWidth={1.5} /> 断开
                      </>
                    ) : (
                      <>
                        <Plug size={13} strokeWidth={1.5} /> 连接
                      </>
                    )}
                  </Button>
                  <Button
                    variant="ghost"
                    size="icon"
                    title="删除账号"
                    aria-label="删除账号"
                    disabled={busyId === acc.id}
                    onClick={() => void handleRemove(acc)}
                  >
                    <Trash2 size={13} strokeWidth={1.5} />
                  </Button>
                </div>
              </div>
            ))
          )}
        </PanelBody>
      </Panel>

      <Panel>
        <PanelHeader title="私聊配对审批" />
        <PanelBody style={{ gap: 8 }}>
          <div style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-muted)" }}>
            陌生飞书用户首次私聊启用 pairing 策略的助手时会生成 6 位配对码，经批准后方可建立信任。
          </div>
          {pairings.length === 0 ? (
            <div
              style={{
                fontSize: "var(--zf-text-xs)",
                color: "var(--zf-text-muted)",
                padding: "8px 0",
              }}
            >
              暂无配对审批记录
            </div>
          ) : (
            pairings.map((p) => (
              <div
                key={p.code}
                style={{
                  display: "flex",
                  alignItems: "center",
                  justifyContent: "space-between",
                  gap: 12,
                  padding: "10px 14px",
                  borderRadius: "var(--zf-radius-md)",
                  border: "1px solid var(--zf-border-subtle)",
                  background: "var(--zf-bg-canvas)",
                }}
              >
                <div style={{ display: "flex", alignItems: "center", gap: 10 }}>
                  <span
                    className="zf-tabular"
                    style={{
                      fontFamily: "var(--zf-font-mono)",
                      fontWeight: 600,
                      fontSize: "var(--zf-text-sm)",
                      color: "var(--zf-text-primary)",
                    }}
                  >
                    {p.code}
                  </span>
                  <span style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-secondary)" }}>
                    {p.display_name}（{p.external_user_id}） · 账号 {p.account_id}
                  </span>
                  <Badge variant={statusVariant(p.status)}>{statusLabel(p.status)}</Badge>
                </div>
                {p.status === "pending" && (
                  <div style={{ display: "inline-flex", gap: 6 }}>
                    <Button
                      variant="primary"
                      size="sm"
                      disabled={busyId === p.code}
                      onClick={() => void handlePairing(p.code, true)}
                    >
                      <Check size={13} strokeWidth={1.5} /> 批准
                    </Button>
                    <Button
                      variant="ghost"
                      size="sm"
                      disabled={busyId === p.code}
                      onClick={() => void handlePairing(p.code, false)}
                    >
                      <X size={13} strokeWidth={1.5} /> 拒绝
                    </Button>
                  </div>
                )}
              </div>
            ))
          )}
        </PanelBody>
      </Panel>

      <Modal
        open={modalOpen}
        onClose={() => setModalOpen(false)}
        title="添加飞书 / Lark 机器人账号"
        subtitle="建议使用 env:环境变量名 方式引用 App Secret，避免明文密钥落盘。"
        footer={
          <>
            <Button variant="ghost" size="sm" onClick={() => setModalOpen(false)}>
              取消
            </Button>
            <Button
              variant="primary"
              size="sm"
              disabled={busyId === "__save__"}
              onClick={() => void handleSaveAccount()}
            >
              {busyId === "__save__" ? "保存中…" : "保存账号"}
            </Button>
          </>
        }
      >
        <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
          <Field label="账号 ID" hint="唯一标识，例如 feishu-main">
            <Input
              value={formId}
              onChange={(e) => setFormId(e.target.value)}
              placeholder="feishu-main"
            />
          </Field>
          <Field label="显示名称">
            <Input
              value={formName}
              onChange={(e) => setFormName(e.target.value)}
              placeholder="主飞书机器人"
            />
          </Field>
          <Field label="服务区域">
            <Select
              value={formRegion}
              onValueChange={setFormRegion}
              options={[
                { value: "feishu", label: "飞书（中国大陆 open.feishu.cn）" },
                { value: "lark", label: "Lark（国际版 open.larksuite.com）" },
              ]}
            />
          </Field>
          <Field label="App ID">
            <Input
              value={formAppId}
              onChange={(e) => setFormAppId(e.target.value)}
              placeholder="cli_xxxxxxxxxx"
            />
          </Field>
          <Field label="App Secret 引用" hint="推荐填写 env:FEISHU_SECRET_MAIN">
            <Input
              value={formSecretRef}
              onChange={(e) => setFormSecretRef(e.target.value)}
              placeholder="env:FEISHU_SECRET_MAIN"
            />
          </Field>
        </div>
      </Modal>
    </div>
  );
}

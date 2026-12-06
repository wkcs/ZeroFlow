import {
  useEffect,
  useMemo,
  useRef,
  useState,
  type ClipboardEvent,
  type DragEvent,
  type KeyboardEvent,
} from "react";
import {
  ArrowUp,
  Check,
  Clock,
  Cpu,
  FileText,
  Paperclip,
  Send,
  Slash,
  Square,
  X,
} from "lucide-react";
import type { RuntimeStatus, RuntimeView } from "../../types";
import {
  SLASH_COMMANDS,
  type ChatAttachment,
  type QueuedFollowupItem,
  type SlashCommandDef,
} from "./chatTypes";

interface Props {
  runtimeConfigs: RuntimeView[];
  selectedRuntimeId: string;
  selectedModelId: string;
  selectedEffort: string;
  onSelectModel: (runtimeId: string, modelId: string, defaultEffort?: string) => void;
  onSelectEffort: (effort: string) => void;
  onSend: (payload: {
    text: string;
    attachments: ChatAttachment[];
    slashCommand?: string;
  }) => Promise<void> | void;
  onExecuteSlash?: (cmd: SlashCommandDef, args: string) => Promise<boolean> | boolean;
  isBusy?: boolean;
  activeNodes?: string[];
  queuedMessages?: QueuedFollowupItem[];
  onInterrupt?: () => void;
  onQueueMessage?: (payload: { text: string; attachments: ChatAttachment[] }) => void;
  onSteerMessage?: (payload: { text: string; attachments: ChatAttachment[] }) => Promise<void> | void;
  onRemoveQueued?: (id: string) => void;
  onPromoteQueuedToSteer?: (item: QueuedFollowupItem) => void;
  disabled?: boolean;
}

const STATUS_DOT_COLOR: Record<RuntimeStatus, string> = {
  ready: "var(--zf-ok)",
  need_login: "var(--zf-warn)",
  offline: "var(--zf-err)",
  disabled: "var(--zf-text-faint)",
};

const STATUS_TEXT: Record<RuntimeStatus, string> = {
  ready: "就绪",
  need_login: "需登录",
  offline: "离线",
  disabled: "禁用",
};

function formatSize(bytes: number): string {
  if (bytes < 1024) return `${bytes}B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)}KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)}MB`;
}

function formatCtx(ctx: number): string {
  return `${Math.round(ctx / 1000)}K`;
}

async function fileToAttachment(file: File): Promise<ChatAttachment> {
  const id = `att-${Date.now()}-${Math.random().toString(36).slice(2, 7)}`;
  const isImage = file.type.startsWith("image/");
  let previewUrl: string | undefined;
  let textPreview: string | undefined;

  if (isImage) {
    previewUrl = URL.createObjectURL(file);
  } else if (file.size <= 24 * 1024) {
    try {
      textPreview = await file.text();
    } catch {
      textPreview = undefined;
    }
  }

  return {
    id,
    name: file.name,
    size: file.size,
    mime: file.type || "application/octet-stream",
    previewUrl,
    textPreview,
  };
}

export function ChatComposer({
  runtimeConfigs,
  selectedRuntimeId,
  selectedModelId,
  selectedEffort,
  onSelectModel,
  onSelectEffort,
  onSend,
  onExecuteSlash,
  isBusy = false,
  activeNodes = [],
  queuedMessages = [],
  onInterrupt,
  onQueueMessage,
  onSteerMessage,
  onRemoveQueued,
  onPromoteQueuedToSteer,
  disabled = false,
}: Props) {
  const [text, setText] = useState("");
  const [attachments, setAttachments] = useState<ChatAttachment[]>([]);
  const [dragging, setDragging] = useState(false);
  const [modelOpen, setModelOpen] = useState(false);
  const [effortOpen, setEffortOpen] = useState(false);
  const [slashIndex, setSlashIndex] = useState(0);
  const [forceSlashOpen, setForceSlashOpen] = useState(false);
  const [sending, setSending] = useState(false);

  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const textareaRef = useRef<HTMLTextAreaElement | null>(null);
  const composerRef = useRef<HTMLDivElement | null>(null);

  const slashQuery = useMemo(() => {
    if (forceSlashOpen && !text.startsWith("/")) return "";
    const match = /^\/([a-zA-Z0-9_-]*)$/.exec(text);
    return match ? match[1].toLowerCase() : null;
  }, [text, forceSlashOpen]);

  const filteredCommands = useMemo(() => {
    if (slashQuery === null) return [];
    return SLASH_COMMANDS.filter((c) =>
      c.command.slice(1).toLowerCase().startsWith(slashQuery)
    );
  }, [slashQuery]);

  const slashOpen = slashQuery !== null && filteredCommands.length > 0;

  useEffect(() => {
    setSlashIndex(0);
  }, [slashQuery]);

  useEffect(() => {
    const onDocClick = (e: MouseEvent) => {
      if (!composerRef.current?.contains(e.target as Node)) {
        setModelOpen(false);
        setEffortOpen(false);
        setForceSlashOpen(false);
      }
    };
    document.addEventListener("mousedown", onDocClick);
    return () => document.removeEventListener("mousedown", onDocClick);
  }, []);

  const addFiles = async (files: FileList | File[]) => {
    const arr = Array.from(files);
    if (arr.length === 0) return;
    const mapped = await Promise.all(arr.map(fileToAttachment));
    setAttachments((prev) => [...prev, ...mapped]);
  };

  const removeAttachment = (id: string) => {
    setAttachments((prev) => {
      const target = prev.find((a) => a.id === id);
      if (target?.previewUrl) URL.revokeObjectURL(target.previewUrl);
      return prev.filter((a) => a.id !== id);
    });
  };

  const triggerSlashCommand = async (cmd: SlashCommandDef, args = "") => {
    setForceSlashOpen(false);
    if (cmd.command === "/clear") {
      setText("");
      setAttachments([]);
      return;
    }
    if (onExecuteSlash) {
      const handled = await onExecuteSlash(cmd, args);
      if (handled) {
        setText("");
        return;
      }
    }
    const finalText = args ? `${cmd.command} ${args}` : cmd.command;
    if (isBusy && onQueueMessage) {
      onQueueMessage({ text: finalText, attachments });
      setText("");
      setAttachments([]);
      return;
    }
    setText("");
    setSending(true);
    try {
      await onSend({
        text: finalText,
        attachments,
        slashCommand: cmd.command,
      });
      setAttachments([]);
    } finally {
      setSending(false);
    }
  };

  const handleQueueCurrent = () => {
    const trimmed = text.trim();
    if ((!trimmed && attachments.length === 0) || !onQueueMessage) return;
    onQueueMessage({ text: trimmed, attachments: [...attachments] });
    setText("");
    setAttachments([]);
    setForceSlashOpen(false);
  };

  const handleSteerCurrent = async () => {
    const trimmed = text.trim();
    if ((!trimmed && attachments.length === 0) || !onSteerMessage) return;
    const curAtts = [...attachments];
    setText("");
    setAttachments([]);
    setForceSlashOpen(false);
    await onSteerMessage({ text: trimmed, attachments: curAtts });
  };

  const handleSubmit = async () => {
    const trimmed = text.trim();
    if ((!trimmed && attachments.length === 0) || disabled) return;

    if (trimmed.startsWith("/")) {
      const parts = trimmed.split(/\s+/);
      const matched = SLASH_COMMANDS.find((c) => c.command === parts[0]);
      if (matched) {
        await triggerSlashCommand(matched, parts.slice(1).join(" "));
        return;
      }
    }

    if (isBusy || sending) {
      handleQueueCurrent();
      return;
    }

    setText("");
    setForceSlashOpen(false);
    const currentAtts = [...attachments];
    setAttachments([]);
    setSending(true);
    try {
      await onSend({ text: trimmed, attachments: currentAtts });
    } finally {
      setSending(false);
    }
  };

  const handleKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    if (slashOpen) {
      if (e.key === "ArrowDown") {
        e.preventDefault();
        setSlashIndex((i) => (i + 1) % filteredCommands.length);
        return;
      }
      if (e.key === "ArrowUp") {
        e.preventDefault();
        setSlashIndex((i) => (i - 1 + filteredCommands.length) % filteredCommands.length);
        return;
      }
      if (e.key === "Tab" || (e.key === "Enter" && !e.shiftKey)) {
        e.preventDefault();
        const chosen = filteredCommands[slashIndex];
        if (chosen) void triggerSlashCommand(chosen);
        return;
      }
      if (e.key === "Escape") {
        e.preventDefault();
        setForceSlashOpen(false);
        return;
      }
    }

    if (e.key === "Enter" && (e.ctrlKey || e.metaKey) && isBusy && onSteerMessage) {
      e.preventDefault();
      void handleSteerCurrent();
      return;
    }

    if (e.key === "Enter" && !e.shiftKey) {
      e.preventDefault();
      void handleSubmit();
    }
  };

  const handlePaste = (e: ClipboardEvent<HTMLTextAreaElement>) => {
    const files = e.clipboardData?.files;
    if (files && files.length > 0) {
      e.preventDefault();
      void addFiles(files);
    }
  };

  const handleDrop = (e: DragEvent<HTMLDivElement>) => {
    e.preventDefault();
    setDragging(false);
    if (e.dataTransfer?.files?.length) {
      void addFiles(e.dataTransfer.files);
    }
  };

  const enabledRuntimes = useMemo(
    () => runtimeConfigs.filter((r) => r.enabled),
    [runtimeConfigs]
  );
  const activeRuntime = enabledRuntimes.find((r) => r.runtime_id === selectedRuntimeId);
  const activeModels = activeRuntime?.scan?.models ?? [];
  const activeModelObj = activeModels.find((m) => m.id === selectedModelId);
  const supportedEfforts = activeModelObj?.supported_reasoning_efforts ?? [];
  const hasDraft = Boolean(text.trim() || attachments.length > 0);
  const runtimeTooltip = `${activeRuntime?.display_name ?? (selectedRuntimeId || "Runtime")}${
    activeModelObj ? ` · ${activeModelObj.display_name}` : selectedModelId ? ` · ${selectedModelId}` : ""
  }`;

  return (
    <div ref={composerRef} className="zf-t3-composer-shell">
      {isBusy && activeNodes.length > 0 && (
        <div className="zf-t3-active-nodes-pill">
          <span className="zf-spinner zf-spinner-sm zf-spinner-info" aria-hidden="true" />
          <span>等待子节点返回：{activeNodes.join(", ")}</span>
        </div>
      )}

      {queuedMessages.length > 0 && (
        <div className="zf-t3-queue-tray">
          <div className="zf-t3-queue-head">
            <Clock size={12} />
            <span>待发送队列 ({queuedMessages.length})</span>
          </div>
          <div className="zf-t3-queue-list">
            {queuedMessages.map((q) => (
              <div key={q.id} className="zf-t3-queue-item">
                <span className="zf-t3-queue-text" title={q.text}>
                  {q.text || "(附件)"}
                  {q.attachments.length > 0 ? ` · ${q.attachments.length} 附件` : ""}
                </span>
                <div className="zf-t3-queue-actions">
                  {isBusy && onPromoteQueuedToSteer && (
                    <button
                      type="button"
                      className="zf-t3-queue-btn"
                      title="立即插入当前运行中的编排会话"
                      onClick={() => onPromoteQueuedToSteer(q)}
                    >
                      <Send size={10} /> 插入
                    </button>
                  )}
                  {onRemoveQueued && (
                    <button
                      type="button"
                      className="zf-t3-queue-remove"
                      title="移出队列"
                      onClick={() => onRemoveQueued(q.id)}
                    >
                      <X size={11} />
                    </button>
                  )}
                </div>
              </div>
            ))}
          </div>
        </div>
      )}

      <div
        className={`zf-t3-composer-card ${dragging ? "is-dragging" : ""}`.trim()}
        onDragOver={(e) => {
          e.preventDefault();
          setDragging(true);
        }}
        onDragLeave={() => setDragging(false)}
        onDrop={handleDrop}
      >
        {slashOpen && (
          <div className="zf-composer-popover zf-slash-menu" role="listbox">
            {filteredCommands.map((cmd, idx) => (
              <button
                key={cmd.command}
                type="button"
                role="option"
                aria-selected={idx === slashIndex}
                className={`zf-slash-item ${idx === slashIndex ? "is-active" : ""}`.trim()}
                onMouseEnter={() => setSlashIndex(idx)}
                onClick={() => void triggerSlashCommand(cmd)}
              >
                <span className="zf-slash-cmd zf-mono">{cmd.label}</span>
                <span className="zf-slash-desc">{cmd.description}</span>
              </button>
            ))}
          </div>
        )}

        {modelOpen && (
          <div className="zf-composer-popover zf-model-menu">
            {enabledRuntimes.length === 0 ? (
              <div
                style={{
                  padding: "8px 10px",
                  fontSize: "var(--zf-text-xs)",
                  color: "var(--zf-text-muted)",
                }}
              >
                暂无已启用的可用运行时（请在「设置 → 运行时」中扫描或启用）
              </div>
            ) : (
              enabledRuntimes.map((rt) => {
                const models = rt.scan?.models ?? [];
                return (
                  <div key={rt.runtime_id} className="zf-model-group">
                    <div className="zf-model-group-head">
                      <span>
                        {rt.display_name} · {STATUS_TEXT[rt.status]}
                      </span>
                      <span
                        className="zf-dot"
                        style={{ background: STATUS_DOT_COLOR[rt.status] }}
                      />
                    </div>
                    {models.length === 0 ? (
                      <div
                        style={{
                          padding: "5px 8px",
                          fontSize: "var(--zf-text-2xs)",
                          color: "var(--zf-text-faint)",
                        }}
                      >
                        未发现可用模型（请在「设置 → 运行时」页扫描）
                      </div>
                    ) : (
                      models.map((m) => {
                        const isSelected =
                          selectedRuntimeId === rt.runtime_id && selectedModelId === m.id;
                        return (
                          <button
                            key={`${rt.runtime_id}/${m.id}`}
                            type="button"
                            className={`zf-model-item ${isSelected ? "is-selected" : ""}`.trim()}
                            onClick={() => {
                              onSelectModel(
                                rt.runtime_id,
                                m.id,
                                m.default_reasoning_effort ?? rt.default_reasoning_effort ?? ""
                              );
                              setModelOpen(false);
                            }}
                          >
                            <span className="zf-model-item-main">
                              <span>{m.display_name}</span>
                              <code className="zf-model-id">{m.id}</code>
                            </span>
                            <span className="zf-model-item-meta">
                              {m.context_window > 0 && (
                                <span className="zf-tabular">{formatCtx(m.context_window)}</span>
                              )}
                              {isSelected && <Check size={13} style={{ color: "var(--zf-accent)" }} />}
                            </span>
                          </button>
                        );
                      })
                    )}
                  </div>
                );
              })
            )}
          </div>
        )}

        {effortOpen && supportedEfforts.length > 0 && (
          <div className="zf-composer-popover zf-model-menu">
            <div className="zf-model-group">
              <div className="zf-model-group-head">
                <span>思考等级 · {activeModelObj?.display_name}</span>
              </div>
              {supportedEfforts.map((eff) => {
                const isSelected = selectedEffort === eff;
                return (
                  <button
                    key={eff}
                    type="button"
                    className={`zf-model-item ${isSelected ? "is-selected" : ""}`.trim()}
                    onClick={() => {
                      onSelectEffort(eff);
                      setEffortOpen(false);
                    }}
                  >
                    <span className="zf-model-item-main">
                      <span>
                        {eff}
                        {activeModelObj?.default_reasoning_effort === eff ? " (默认)" : ""}
                      </span>
                    </span>
                    <span className="zf-model-item-meta">
                      {isSelected && <Check size={13} style={{ color: "var(--zf-accent)" }} />}
                    </span>
                  </button>
                );
              })}
            </div>
          </div>
        )}

        {attachments.length > 0 && (
          <div className="zf-composer-attachments">
            {attachments.map((att) => (
              <div key={att.id} className="zf-att-chip">
                {att.previewUrl ? (
                  <img src={att.previewUrl} alt={att.name} className="zf-att-thumb" />
                ) : (
                  <FileText size={13} style={{ color: "var(--zf-text-muted)", flexShrink: 0 }} />
                )}
                <span className="zf-att-name" title={att.name}>
                  {att.name}
                </span>
                <span className="zf-att-size zf-tabular">{formatSize(att.size)}</span>
                <button
                  type="button"
                  className="zf-att-remove"
                  aria-label={`移除 ${att.name}`}
                  onClick={() => removeAttachment(att.id)}
                >
                  <X size={11} />
                </button>
              </div>
            ))}
          </div>
        )}

        <textarea
          ref={textareaRef}
          className="zf-t3-composer-input"
          rows={2}
          disabled={disabled}
          placeholder={
            isBusy
              ? "输入追加指令（Enter 排队，Ctrl+Enter 立即插入）..."
              : "想问什么都可以。输入 / 使用命令，拖拽上传文件"
          }
          value={text}
          onChange={(e) => {
            setText(e.target.value);
            if (forceSlashOpen && !e.target.value.startsWith("/")) {
              setForceSlashOpen(false);
            }
          }}
          onKeyDown={handleKeyDown}
          onPaste={handlePaste}
        />

        <div className="zf-composer-bar">
          <div className="zf-composer-tools">
            <input
              ref={fileInputRef}
              type="file"
              multiple
              hidden
              onChange={(e) => {
                if (e.target.files) void addFiles(e.target.files);
                e.target.value = "";
              }}
            />

            <button
              type="button"
              className="zf-t3-ghost-icon"
              title="上传文件"
              aria-label="上传文件"
              onClick={() => fileInputRef.current?.click()}
            >
              <Paperclip size={15} />
            </button>

            <button
              type="button"
              className={`zf-t3-ghost-icon ${slashOpen ? "is-active" : ""}`.trim()}
              title="斜杠命令 (/)"
              aria-label="斜杠命令"
              onClick={() => {
                if (slashOpen) {
                  setForceSlashOpen(false);
                  if (text === "/") setText("");
                } else {
                  if (!text.startsWith("/")) setText("/");
                  setForceSlashOpen(true);
                  setModelOpen(false);
                  setEffortOpen(false);
                  textareaRef.current?.focus();
                }
              }}
            >
              <Slash size={14} />
            </button>
          </div>

          <div className="zf-composer-submit-group">
            <button
              type="button"
              className={`zf-t3-ghost-icon ${modelOpen ? "is-active" : ""}`.trim()}
              title={`切换运行时 / 模型 (${runtimeTooltip})`}
              aria-label="切换运行时与模型"
              onClick={() => {
                setModelOpen((prev) => !prev);
                setEffortOpen(false);
                setForceSlashOpen(false);
              }}
            >
              <Cpu size={14} />
            </button>

            {supportedEfforts.length > 0 && (
              <button
                type="button"
                className={`zf-t3-ghost-text ${effortOpen ? "is-active" : ""}`.trim()}
                title="思考等级"
                onClick={() => {
                  setEffortOpen((prev) => !prev);
                  setModelOpen(false);
                  setForceSlashOpen(false);
                }}
              >
                {selectedEffort || activeModelObj?.default_reasoning_effort || "Default"}
              </button>
            )}

            {isBusy && hasDraft && (
              <>
                <button
                  type="button"
                  className="zf-t3-ghost-text"
                  title="加入发送队列 (Enter)"
                  onClick={handleQueueCurrent}
                >
                  排队
                </button>
                {onSteerMessage && (
                  <button
                    type="button"
                    className="zf-t3-ghost-text is-accent"
                    title="立即插入当前轮次 (Ctrl+Enter)"
                    onClick={() => void handleSteerCurrent()}
                  >
                    插入
                  </button>
                )}
              </>
            )}

            {isBusy && onInterrupt ? (
              <button
                type="button"
                className="zf-t3-stop-circle"
                title="停止编排与所有运行中的子节点 Agent"
                aria-label="停止"
                onClick={onInterrupt}
              >
                <Square size={10} fill="currentColor" />
              </button>
            ) : (
              <button
                type="button"
                className="zf-t3-send-circle"
                aria-label="发送"
                disabled={sending || disabled || !hasDraft}
                onClick={() => void handleSubmit()}
              >
                <ArrowUp size={15} />
              </button>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}

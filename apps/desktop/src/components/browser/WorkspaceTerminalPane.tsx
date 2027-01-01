import { useEffect, useMemo, useRef, useState } from "react";
import { FitAddon } from "@xterm/addon-fit";
import { WebLinksAddon } from "@xterm/addon-web-links";
import { Terminal, type ITheme } from "@xterm/xterm";
import "@xterm/xterm/css/xterm.css";
import {
  CheckSquare,
  ClipboardPaste,
  Copy,
  Plus,
  RotateCcw,
  Terminal as TerminalIcon,
  Trash2,
} from "lucide-react";
import { api, isTauriEnv } from "../../api";
import { useI18n } from "../../i18n";
import { formatModCombo, matchesModKey } from "../../platform";
import { subscribeHostEvent, useHostStore } from "../../stores/hostStore";
import { useTheme } from "../../theme/ThemeProvider";
import { LOCAL_HOST_ID, type HostId, type PtyOutputEvent } from "../../types";
import { attachContextMenu, copyTextWithFeedback } from "../context-menu";
import { Badge, Button, toast } from "../ui";

interface Props {
  /** 所属主机 ID（默认 `"local"`，远端严格走 `api.forHost(hostId)` 并按 `envelope.host_id` 隔离输出） */
  hostId?: HostId;
  sessionId: string;
  initialCwd: string;
  isActive?: boolean;
  onNewTerminal?: () => void;
}

/** Base64 解码为原始字节数组，避免跨分包的 UTF-8 多字节字符被破坏 */
function decodeBase64ToBytes(b64: string): Uint8Array {
  if (!b64) return new Uint8Array(0);
  const bin = window.atob(b64);
  const bytes = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) {
    bytes[i] = bin.charCodeAt(i);
  }
  return bytes;
}

/** 从当前主题计算后的 CSS 变量构建 xterm 调色板（兼容 5 套主题 × 亮/暗模式） */
function buildXtermTheme(mode: "dark" | "light"): ITheme {
  const cs = window.getComputedStyle(document.documentElement);
  const get = (name: string, fallback: string) => cs.getPropertyValue(name).trim() || fallback;

  const bg = get("--zf-bg-inset", mode === "dark" ? "#0d0d0e" : "#f7f7f8");
  const fg = get("--zf-text-primary", mode === "dark" ? "#ededed" : "#171717");
  const accent = get("--zf-accent", mode === "dark" ? "#ededed" : "#171717");

  if (mode === "dark") {
    return {
      background: bg,
      foreground: fg,
      cursor: accent,
      cursorAccent: bg,
      selectionBackground: "rgba(124, 156, 255, 0.28)",
      black: "#27272a",
      red: "#f08084",
      green: "#72d6a6",
      yellow: "#f0c26b",
      blue: "#8bb8f9",
      magenta: "#c1aef2",
      cyan: "#67e8f9",
      white: "#e4e4e7",
      brightBlack: "#71717a",
      brightRed: "#fca5a5",
      brightGreen: "#86efac",
      brightYellow: "#fde68a",
      brightBlue: "#93c5fd",
      brightMagenta: "#d8b4fe",
      brightCyan: "#a5f3fc",
      brightWhite: "#fafafa",
    };
  }

  return {
    background: bg,
    foreground: fg,
    cursor: accent,
    cursorAccent: bg,
    selectionBackground: "rgba(37, 99, 235, 0.18)",
    black: "#18181b",
    red: "#b91c1c",
    green: "#15803d",
    yellow: "#925b0a",
    blue: "#1d4ed8",
    magenta: "#5637b8",
    cyan: "#0e7490",
    white: "#e4e4e7",
    brightBlack: "#52525b",
    brightRed: "#dc2626",
    brightGreen: "#16a34a",
    brightYellow: "#c47f17",
    brightBlue: "#2563eb",
    brightMagenta: "#6d4cd6",
    brightCyan: "#0891b2",
    brightWhite: "#f4f4f5",
  };
}

/**
 * VS Code 级内嵌终端：
 * - 基于 xterm.js + FitAddon + WebLinksAddon
 * - 对接后端 `portable-pty` 真伪终端，完整支持 zsh/bash/vim/less/Tab 补全/Ctrl+C/真彩色/中文零乱码
 */
export function WorkspaceTerminalPane({
  hostId = LOCAL_HOST_ID,
  sessionId,
  initialCwd,
  isActive = true,
  onNewTerminal,
}: Props) {
  const { t } = useI18n();
  const { theme, resolvedMode } = useTheme();
  const { statuses } = useHostStore();
  const hostApi = useMemo(() => api.forHost(hostId), [hostId]);
  const hostPhase =
    hostId === LOCAL_HOST_ID ? "connected" : statuses[hostId]?.phase ?? "disconnected";
  const hostPhaseRef = useRef(hostPhase);
  hostPhaseRef.current = hostPhase;
  const prevHostPhaseRef = useRef(hostPhase);
  const attachSeqRef = useRef(0);
  const hostRef = useRef<HTMLDivElement | null>(null);
  const termRef = useRef<Terminal | null>(null);
  const fitRef = useRef<FitAddon | null>(null);
  const openedRef = useRef(false);
  const lastSizeRef = useRef<{ cols: number; rows: number }>({ cols: 0, rows: 0 });

  const [shellName, setShellName] = useState<string>("shell");
  const [cwd, setCwd] = useState<string>(initialCwd);
  const [exited, setExited] = useState<boolean>(false);
  const [exitCode, setExitCode] = useState<number | null>(null);
  const [restartTick, setRestartTick] = useState<number>(0);

  // 实时同步 ZeroFlow 主题与明暗模式到 xterm 画布
  useEffect(() => {
    if (termRef.current) {
      termRef.current.options.theme = buildXtermTheme(resolvedMode);
    }
  }, [theme, resolvedMode]);

  // 初始化 xterm.js 实例并绑定 PTY 双向数据流
  useEffect(() => {
    const container = hostRef.current;
    if (!container) return;

    const term = new Terminal({
      cursorBlink: true,
      cursorStyle: "bar",
      fontFamily:
        '"JetBrains Mono", "Cascadia Code", "SF Mono", Menlo, Monaco, Consolas, monospace',
      fontSize: 13,
      lineHeight: 1.35,
      scrollback: 5000,
      macOptionIsMeta: true,
      allowProposedApi: false,
      theme: buildXtermTheme(resolvedMode),
    });

    const fitAddon = new FitAddon();
    const webLinksAddon = new WebLinksAddon();
    term.loadAddon(fitAddon);
    term.loadAddon(webLinksAddon);
    term.open(container);

    termRef.current = term;
    fitRef.current = fitAddon;
    openedRef.current = false;
    setExited(false);
    setExitCode(null);

    const safeFitAndResize = () => {
      if (!container.isConnected) return;
      if (container.clientWidth < 16 || container.clientHeight < 16) return;
      try {
        fitAddon.fit();
      } catch {
        return;
      }
      const cols = term.cols;
      const rows = term.rows;
      if (
        openedRef.current &&
        isTauriEnv() &&
        (lastSizeRef.current.cols !== cols || lastSizeRef.current.rows !== rows)
      ) {
        lastSizeRef.current = { cols, rows };
        void hostApi.ptyResize(sessionId, cols, rows).catch(() => {});
      }
    };

    // 跨平台清屏与复制快捷键（遵循 platform/shortcuts.ts 修饰键约定）
    term.attachCustomKeyEventHandler((ev) => {
      if (ev.type !== "keydown") return true;
      if (matchesModKey(ev) && ev.key.toLowerCase() === "k" && !ev.shiftKey) {
        ev.preventDefault();
        term.clear();
        return false;
      }
      if (matchesModKey(ev) && ev.key.toLowerCase() === "c" && term.hasSelection()) {
        void navigator.clipboard.writeText(term.getSelection()).catch(() => {});
        return false;
      }
      return true;
    });

    let disposed = false;
    let unlisten: (() => void) | undefined;

    if (isTauriEnv()) {
      // 统一订阅 zeroflow://host-event 中的 PTY 输出，严格校验 envelope.host_id === hostId 防本机双写与跨机串流
      unlisten = subscribeHostEvent<PtyOutputEvent>("zeroflow://pty-output", (envelope) => {
        if (disposed || envelope.host_id !== hostId) return;
        const ev = envelope.payload;
        if (!ev || ev.session_id !== sessionId) return;
        if (ev.data_b64) {
          term.write(decodeBase64ToBytes(ev.data_b64));
        }
        if (ev.exited) {
          setExited(true);
          setExitCode(ev.exit_code);
          term.writeln(
            `\r\n\x1b[90m[进程已退出${ev.exit_code !== null ? `，退出码 ${ev.exit_code}` : ""}]\x1b[0m`
          );
        }
      });

      const dataDisp = term.onData((data) => {
        void hostApi.ptyWrite(sessionId, data).catch(() => {});
      });

      // 首帧完成布局拟合后再启动 PTY，确保初始 COLUMNS / LINES 精确；
      // 统一使用 attachSeqRef 与最新 hostPhaseRef 协调首帧与重连状态机，杜绝双重 ptyOpen
      let raf: number | null = null;
      if (hostId !== LOCAL_HOST_ID && hostPhaseRef.current !== "connected") {
        openedRef.current = false;
        term.writeln("\x1b[90m远端主机当前未连接，重连成功后将自动恢复终端会话。\x1b[0m");
      } else {
        const mountSeq = ++attachSeqRef.current;
        raf = window.requestAnimationFrame(() => {
          if (disposed || attachSeqRef.current !== mountSeq) return;
          if (container.clientWidth >= 16 && container.clientHeight >= 16) {
            try {
              fitAddon.fit();
            } catch {
              // ignore
            }
          }
          const cols = Math.max(20, term.cols || 80);
          const rows = Math.max(6, term.rows || 24);
          lastSizeRef.current = { cols, rows };

          if (hostId !== LOCAL_HOST_ID && hostPhaseRef.current !== "connected") {
            openedRef.current = false;
            term.writeln("\x1b[90m远端主机当前未连接，重连成功后将自动恢复终端会话。\x1b[0m");
            return;
          }

          const seq = ++attachSeqRef.current;
          void hostApi
            .ptyOpen(sessionId, initialCwd, cols, rows)
            .then((res) => {
              if (disposed || seq !== attachSeqRef.current || termRef.current !== term) return;
              openedRef.current = true;
              setShellName(res.shell || "shell");
              if (res.cwd) setCwd(res.cwd);
              if (res.backlog_b64) {
                term.write(decodeBase64ToBytes(res.backlog_b64));
              }
              window.requestAnimationFrame(safeFitAndResize);
            })
            .catch((err) => {
              if (disposed || seq !== attachSeqRef.current || termRef.current !== term) return;
              term.writeln(`\x1b[31m启动终端失败: ${String(err)}\x1b[0m`);
            });
        });
      }

      let resizeRaf: number | null = null;
      const ro = new ResizeObserver(() => {
        if (resizeRaf !== null) return;
        resizeRaf = window.requestAnimationFrame(() => {
          resizeRaf = null;
          safeFitAndResize();
        });
      });
      ro.observe(container);

      return () => {
        disposed = true;
        attachSeqRef.current += 1;
        openedRef.current = false;
        if (raf !== null) window.cancelAnimationFrame(raf);
        if (resizeRaf !== null) window.cancelAnimationFrame(resizeRaf);
        ro.disconnect();
        dataDisp.dispose();
        unlisten?.();
        term.dispose();
        termRef.current = null;
        fitRef.current = null;
      };
    }

    // 浏览器预览模式：提供干净的 xterm 预览提示
    setShellName("preview");
    term.writeln("\x1b[90mZeroFlow 内嵌终端（浏览器预览模式）\x1b[0m");
    term.writeln("\x1b[90m通过 Tauri 桌面端启动后将自动接入系统真实 PTY 登录 Shell。\x1b[0m\r\n");
    term.write("\x1b[32m$\x1b[0m ");
    const dataDisp = term.onData((data) => {
      if (data === "\r") term.write("\r\n\x1b[32m$\x1b[0m ");
      else if (data === "\x7f") term.write("\b \b");
      else term.write(data);
    });
    const ro = new ResizeObserver(() => safeFitAndResize());
    ro.observe(container);
    window.requestAnimationFrame(safeFitAndResize);

    return () => {
      disposed = true;
      ro.disconnect();
      dataDisp.dispose();
      term.dispose();
      termRef.current = null;
      fitRef.current = null;
    };
    // 仅在所属主机、会话 ID、初始目录或手动重启时重建 PTY
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [hostId, sessionId, initialCwd, restartTick]);

  // 远端主机断开时立即重置附着状态，从非 connected 恢复至 connected 时自动重新附着 PTY 并无损回放 backlog_b64
  useEffect(() => {
    const prevPhase = prevHostPhaseRef.current;
    prevHostPhaseRef.current = hostPhase;
    if (hostId === LOCAL_HOST_ID || !isTauriEnv()) return;

    if (hostPhase !== "connected") {
      openedRef.current = false;
      attachSeqRef.current += 1;
      return;
    }

    if (prevPhase === "connected") return;

    const term = termRef.current;
    if (!term) return;

    const seq = ++attachSeqRef.current;
    const cols = Math.max(20, term.cols || lastSizeRef.current.cols || 80);
    const rows = Math.max(6, term.rows || lastSizeRef.current.rows || 24);
    lastSizeRef.current = { cols, rows };

    void hostApi
      .ptyOpen(sessionId, initialCwd, cols, rows)
      .then((res) => {
        if (seq !== attachSeqRef.current || termRef.current !== term) return;
        openedRef.current = true;
        setExited(false);
        setExitCode(null);
        setShellName(res.shell || "shell");
        if (res.cwd) setCwd(res.cwd);
        // 无论 backlog_b64 是否为空都先 reset 清掉断线提示，避免输出叠加
        term.reset();
        if (res.backlog_b64) {
          term.write(decodeBase64ToBytes(res.backlog_b64));
        }
        window.requestAnimationFrame(() => {
          try {
            fitRef.current?.fit();
            if (
              termRef.current === term &&
              (lastSizeRef.current.cols !== term.cols || lastSizeRef.current.rows !== term.rows)
            ) {
              lastSizeRef.current = { cols: term.cols, rows: term.rows };
              void hostApi.ptyResize(sessionId, term.cols, term.rows).catch(() => {});
            }
          } catch {
            // ignore
          }
        });
      })
      .catch((err) => {
        if (seq !== attachSeqRef.current || termRef.current !== term) return;
        term.writeln(`\r\n\x1b[31m重连恢复终端失败: ${String(err)}\x1b[0m`);
      });

    return () => {
      if (attachSeqRef.current === seq) {
        attachSeqRef.current += 1;
      }
    };
  }, [hostApi, hostId, hostPhase, initialCwd, sessionId]);

  // 切回终端标签时重新拟合尺寸并聚焦输入框
  useEffect(() => {
    if (!isActive) return;
    const raf = window.requestAnimationFrame(() => {
      const container = hostRef.current;
      const fitAddon = fitRef.current;
      const term = termRef.current;
      if (!container || !fitAddon || !term) return;
      if (container.clientWidth >= 16 && container.clientHeight >= 16) {
        try {
          fitAddon.fit();
          if (
            openedRef.current &&
            isTauriEnv() &&
            (lastSizeRef.current.cols !== term.cols || lastSizeRef.current.rows !== term.rows)
          ) {
            lastSizeRef.current = { cols: term.cols, rows: term.rows };
            void hostApi.ptyResize(sessionId, term.cols, term.rows).catch(() => {});
          }
        } catch {
          // ignore
        }
      }
      term.focus();
    });
    return () => window.cancelAnimationFrame(raf);
  }, [hostApi, isActive, sessionId]);

  const shortCwd = useMemo(() => {
    if (!cwd) return "~";
    const parts = cwd.split(/[\\/]/).filter(Boolean);
    if (parts.length <= 2) return cwd;
    return `…/${parts.slice(-2).join("/")}`;
  }, [cwd]);

  const handleRestart = async () => {
    if (isTauriEnv()) {
      await hostApi.ptyClose(sessionId).catch(() => {});
    }
    setRestartTick((t) => t + 1);
  };

  return (
    <div className="zf-xterm-shell">
      <div className="zf-xterm-bar">
        <div className="zf-xterm-bar-meta">
          <TerminalIcon size={12} strokeWidth={1.5} style={{ color: "var(--zf-text-muted)", flexShrink: 0 }} />
          <span className="zf-xterm-shell-name zf-mono">{shellName}</span>
          <span className="zf-xterm-cwd zf-mono" title={cwd}>
            {shortCwd}
          </span>
          {exited && (
            <Badge variant={exitCode === 0 ? "ok" : "warn"} mono>
              已退出{exitCode !== null ? ` (${exitCode})` : ""}
            </Badge>
          )}
        </div>

        <div className="zf-xterm-bar-actions">
          {exited && (
            <Button
              variant="secondary"
              size="xs"
              title="重启 Shell"
              onClick={() => void handleRestart()}
            >
              <RotateCcw size={11} /> 重启
            </Button>
          )}
          <Button
            variant="ghost"
            size="icon"
            title={`清屏 (${formatModCombo("K")})`}
            aria-label="清屏"
            onClick={() => termRef.current?.clear()}
          >
            <Trash2 size={12} />
          </Button>
          {onNewTerminal && (
            <Button
              variant="ghost"
              size="icon"
              title="新建终端标签页"
              aria-label="新建终端"
              onClick={onNewTerminal}
            >
              <Plus size={13} />
            </Button>
          )}
        </div>
      </div>

      <div
        ref={hostRef}
        className="zf-xterm-canvas"
        onMouseDown={() => termRef.current?.focus()}
        onContextMenu={(e) => {
          const term = termRef.current;
          const selection = term?.hasSelection() ? term.getSelection() : "";
          attachContextMenu(e, {
            replaceEditSection: true,
            sections: [
              {
                id: "terminal:clipboard",
                items: [
                  {
                    id: "terminal:copy",
                    label: t("menu.copy"),
                    icon: <Copy size={13} strokeWidth={1.5} />,
                    shortcut: formatModCombo("C"),
                    disabled: !selection,
                    onSelect: () => {
                      if (!selection) return;
                      void copyTextWithFeedback(selection, t("ctx.copied"), t("ctx.copyFailed"));
                    },
                  },
                  {
                    id: "terminal:paste",
                    label: t("menu.paste"),
                    icon: <ClipboardPaste size={13} strokeWidth={1.5} />,
                    shortcut: formatModCombo("V"),
                    onSelect: () => {
                      if (!navigator.clipboard?.readText) {
                        toast.warn(t("ctx.pasteFailed"));
                        return;
                      }
                      void navigator.clipboard
                        .readText()
                        .then((text) => {
                          if (!text) return;
                          if (isTauriEnv()) {
                            void hostApi.ptyWrite(sessionId, text).catch(() => {});
                          } else {
                            termRef.current?.paste(text);
                          }
                          termRef.current?.focus();
                        })
                        .catch(() => {
                          toast.warn(t("ctx.pasteFailed"));
                        });
                    },
                  },
                  {
                    id: "terminal:select-all",
                    label: t("menu.selectAll"),
                    icon: <CheckSquare size={13} strokeWidth={1.5} />,
                    onSelect: () => {
                      termRef.current?.selectAll();
                    },
                  },
                ],
              },
              {
                id: "terminal:actions",
                items: [
                  {
                    id: "terminal:clear",
                    label: t("ctx.clearTerminal"),
                    icon: <Trash2 size={13} strokeWidth={1.5} />,
                    shortcut: formatModCombo("K"),
                    onSelect: () => {
                      termRef.current?.clear();
                      termRef.current?.focus();
                    },
                  },
                  {
                    id: "terminal:new",
                    label: t("ctx.newTerminal"),
                    icon: <Plus size={13} strokeWidth={1.5} />,
                    hidden: !onNewTerminal,
                    onSelect: () => onNewTerminal?.(),
                  },
                  {
                    id: "terminal:restart",
                    label: t("ctx.restartShell"),
                    icon: <RotateCcw size={13} strokeWidth={1.5} />,
                    onSelect: () => {
                      void handleRestart();
                    },
                  },
                ],
              },
            ],
          });
        }}
      />
    </div>
  );
}

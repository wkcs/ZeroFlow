import { useEffect, useRef, useState } from "react";
import { getTauriVersion, getVersion } from "@tauri-apps/api/app";
import { Check, Copy, ExternalLink } from "lucide-react";
import { api, isTauriEnv } from "../api";
import { useI18n } from "../i18n";
import { getPlatformOS } from "../platform";
import { BrandMark, Button, Modal, toast } from "./ui";

interface AboutModalProps {
  open: boolean;
  onClose: () => void;
}

/** 构建期从 apps/desktop/package.json 注入的兜底版本号（桌面运行时优先读取 Tauri getVersion） */
const FALLBACK_VERSION = __ZF_APP_VERSION__;
const REPOSITORY_URL = "https://github.com/wkcs/ZeroFlow";
const CORE_STACK = "Rust · Tauri 2 · React 19 · SQLite WAL";

const PLATFORM_LABELS: Record<ReturnType<typeof getPlatformOS>, string> = {
  macos: "macOS",
  windows: "Windows",
  linux: "Linux",
};

/**
 * 「关于 ZeroFlow」弹窗：
 * - macOS 应用菜单与 Windows / Linux 顶栏菜单均通过 `menu:about` 动作打开
 * - 展示品牌标识、版本、运行平台、技术栈、许可证、版权与项目主页，并支持一键复制版本信息
 */
export function AboutModal({ open, onClose }: AboutModalProps) {
  const { t } = useI18n();
  const [version, setVersion] = useState(FALLBACK_VERSION);
  const [tauriVersion, setTauriVersion] = useState<string | null>(null);
  const [copiedVersion, setCopiedVersion] = useState(false);
  const [copiedRepo, setCopiedRepo] = useState(false);
  const versionTimerRef = useRef<number | null>(null);
  const repoTimerRef = useRef<number | null>(null);

  // 从 Tauri 宿主读取真实应用版本与 Tauri 版本；浏览器预览模式保留构建配置版本兜底
  useEffect(() => {
    if (!isTauriEnv()) return;
    let active = true;
    void Promise.all([
      getVersion().catch(() => FALLBACK_VERSION),
      getTauriVersion().catch(() => null),
    ]).then(([nextVersion, nextTauri]) => {
      if (!active) return;
      if (nextVersion) setVersion(nextVersion);
      setTauriVersion(nextTauri);
    });
    return () => {
      active = false;
    };
  }, []);

  // 弹窗关闭时清除复制反馈，避免下次打开残留「已复制」
  useEffect(() => {
    if (open) return;
    setCopiedVersion(false);
    setCopiedRepo(false);
  }, [open]);

  useEffect(() => {
    return () => {
      if (versionTimerRef.current !== null) window.clearTimeout(versionTimerRef.current);
      if (repoTimerRef.current !== null) window.clearTimeout(repoTimerRef.current);
    };
  }, []);

  const platformLabel = PLATFORM_LABELS[getPlatformOS()];
  const runtimeLabel = tauriVersion ? `Tauri ${tauriVersion}` : t("about.webPreview");

  const copyText = async (text: string): Promise<boolean> => {
    try {
      await navigator.clipboard.writeText(text);
      return true;
    } catch {
      return false;
    }
  };

  const handleCopyVersionInfo = async () => {
    const payload = [
      `ZeroFlow ${version}`,
      `Platform: ${platformLabel}`,
      `Runtime: ${runtimeLabel}`,
      `Stack: ${CORE_STACK}`,
      "License: MITNC-1.0 (MIT + NO CLAUDE)",
      `Repository: ${REPOSITORY_URL}`,
    ].join("\n");
    if (!(await copyText(payload))) {
      toast.err(t("about.copyFailed"));
      return;
    }
    setCopiedVersion(true);
    if (versionTimerRef.current !== null) window.clearTimeout(versionTimerRef.current);
    versionTimerRef.current = window.setTimeout(() => setCopiedVersion(false), 1600);
  };

  const handleCopyRepository = async () => {
    if (!(await copyText(REPOSITORY_URL))) {
      toast.err(t("about.copyFailed"));
      return;
    }
    setCopiedRepo(true);
    if (repoTimerRef.current !== null) window.clearTimeout(repoTimerRef.current);
    repoTimerRef.current = window.setTimeout(() => setCopiedRepo(false), 1600);
  };

  const handleOpenRepository = () => {
    void api.openExternalUrl(REPOSITORY_URL).catch(() => {
      toast.err(t("about.openFailed"));
    });
  };

  return (
    <Modal
      open={open}
      onClose={onClose}
      title={t("about.title")}
      footer={
        <div className="zf-modal-footer-split">
          <Button
            variant="secondary"
            size="sm"
            leftIcon={
              copiedVersion ? (
                <Check size={13} strokeWidth={1.5} />
              ) : (
                <Copy size={13} strokeWidth={1.5} />
              )
            }
            onClick={() => void handleCopyVersionInfo()}
          >
            {copiedVersion ? t("about.copiedVersionInfo") : t("about.copyVersionInfo")}
          </Button>
          <div className="zf-modal-footer-actions">
            <Button variant="primary" size="sm" onClick={onClose}>
              {t("common.close")}
            </Button>
          </div>
        </div>
      }
    >
      <div className="zf-about-hero">
        <BrandMark size={48} />
        <div className="zf-about-identity">
          <div className="zf-about-name-row">
            <span className="zf-about-name">ZeroFlow</span>
            <span className="zf-about-version zf-tabular">v{version}</span>
          </div>
          <div className="zf-about-tagline">{t("about.tagline")}</div>
        </div>
      </div>

      <p className="zf-about-desc">{t("about.description")}</p>

      <dl className="zf-about-facts">
        <div className="zf-about-fact">
          <dt>{t("about.platform")}</dt>
          <dd>{platformLabel}</dd>
        </div>
        <div className="zf-about-fact">
          <dt>{t("about.runtime")}</dt>
          <dd className="zf-tabular">{runtimeLabel}</dd>
        </div>
        <div className="zf-about-fact">
          <dt>{t("about.stack")}</dt>
          <dd>{CORE_STACK}</dd>
        </div>
        <div className="zf-about-fact">
          <dt>{t("about.license")}</dt>
          <dd>{t("about.licenseValue")}</dd>
        </div>
        <div className="zf-about-fact">
          <dt>{t("about.copyright")}</dt>
          <dd>© 2026 Nick.Hu</dd>
        </div>
        <div className="zf-about-fact">
          <dt>{t("about.repository")}</dt>
          <dd>
            <button
              type="button"
              className="zf-about-link"
              title={t("about.openRepository")}
              onClick={handleOpenRepository}
            >
              <span className="zf-mono">github.com/wkcs/ZeroFlow</span>
              <ExternalLink size={12} strokeWidth={1.5} />
            </button>
            <Button
              variant="ghost"
              size="icon"
              className="zf-about-copy-repo"
              title={t("about.copyRepository")}
              aria-label={t("about.copyRepository")}
              onClick={() => void handleCopyRepository()}
            >
              {copiedRepo ? (
                <Check size={13} strokeWidth={1.5} />
              ) : (
                <Copy size={13} strokeWidth={1.5} />
              )}
            </Button>
          </dd>
        </div>
      </dl>
    </Modal>
  );
}

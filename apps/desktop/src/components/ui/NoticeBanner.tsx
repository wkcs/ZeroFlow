import type { ReactNode } from "react";

export type NoticeTone = "neutral" | "info" | "warn" | "ok" | "err";

export interface NoticeBannerProps {
  tone?: NoticeTone;
  icon?: ReactNode;
  action?: ReactNode;
  className?: string;
  children: ReactNode;
}

/** 紧凑型内联提示条，统一替代各页手写的只读提示条 */
export function NoticeBanner({
  tone = "neutral",
  icon,
  action,
  className = "",
  children,
}: NoticeBannerProps) {
  return (
    <div className={`zf-notice zf-notice-${tone} ${className}`.trim()} role="status">
      <div className="zf-notice-content">
        {icon && <span className="zf-notice-icon">{icon}</span>}
        <span className="zf-notice-text">{children}</span>
      </div>
      {action && <div className="zf-notice-action">{action}</div>}
    </div>
  );
}

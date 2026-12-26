import { useId } from "react";

/** ZeroFlow 彩色品牌标识（与 macOS Dock / icon.png / favicon.svg 保持一致）。 */
export function BrandMark({ size = 20 }: { size?: number }) {
  const gradId = `zf-brand-bg-${useId().replace(/[:]/g, "")}`;
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 64 64"
      fill="none"
      aria-hidden="true"
      className="zf-brand-mark"
      style={{ flexShrink: 0, display: "block" }}
    >
      <defs>
        <linearGradient id={gradId} x1="6" y1="6" x2="58" y2="58" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stopColor="#111622" />
          <stop offset="100%" stopColor="#1d2436" />
        </linearGradient>
      </defs>
      <rect
        x="3"
        y="3"
        width="58"
        height="58"
        rx="14"
        fill={`url(#${gradId})`}
        stroke="#3a465e"
        strokeWidth="2.5"
      />
      <path
        d="M19 21H43L21 43H45"
        stroke="#f4f6fa"
        strokeWidth="5.5"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
      <circle cx="43" cy="21" r="4.8" fill="#38bdf8" stroke="#111622" strokeWidth="1.8" />
      <circle cx="21" cy="43" r="4.8" fill="#34d399" stroke="#111622" strokeWidth="1.8" />
    </svg>
  );
}

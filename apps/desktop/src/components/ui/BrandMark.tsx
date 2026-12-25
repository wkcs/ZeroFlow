// 扁平主题自适应品牌标识：跟随中性表面与当前主题强调色
export function BrandMark({ size = 20 }: { size?: number }) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      aria-hidden="true"
      style={{ flexShrink: 0 }}
    >
      <rect
        x="1.5"
        y="1.5"
        width="21"
        height="21"
        rx="5.5"
        fill="var(--zf-bg-elevated)"
        stroke="var(--zf-border-strong)"
        strokeWidth="1.25"
      />
      <path
        d="M7.5 8H16.2L7.8 16H16.5"
        stroke="var(--zf-text-primary)"
        strokeWidth="2"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
      <circle cx="16.2" cy="8" r="1.75" fill="var(--zf-accent)" />
    </svg>
  );
}

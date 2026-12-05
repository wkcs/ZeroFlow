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
        fill="#13161e"
        stroke="var(--zf-border-strong)"
        strokeWidth="1.25"
      />
      <path
        d="M7.5 8H16.2L7.8 16H16.5"
        stroke="#f4f6fa"
        strokeWidth="2.1"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
      <circle cx="16.2" cy="8" r="1.75" fill="#38bdf8" stroke="#13161e" strokeWidth="0.6" />
      <circle cx="7.8" cy="16" r="1.75" fill="#34d399" stroke="#13161e" strokeWidth="0.6" />
    </svg>
  );
}

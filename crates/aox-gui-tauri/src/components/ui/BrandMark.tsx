export function BrandMark({ size = 24 }: { size?: number }) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 32 32"
      role="img"
      aria-label="AOX"
      className="shrink-0"
    >
      <rect width="32" height="32" rx="9" fill="var(--brand)" opacity="0.16" />
      <path
        d="M9 23.5 15.1 8.6a1 1 0 0 1 1.86 0L23 23.5h-3.1l-1.3-3.3h-6.2l-1.3 3.3H9Zm5.4-6h3.2L16 12.4l-1.6 5.1Z"
        fill="var(--brand)"
      />
      <circle cx="24.5" cy="8.5" r="2.2" fill="var(--accent-focus)" />
    </svg>
  )
}

export function BrandAvatar({ size = 24 }: { size?: number }) {
  return (
    <span
      className="grid shrink-0 place-items-center rounded-[var(--r-md)] bg-[var(--brand)]/15 text-[var(--brand)]"
      style={{ width: size, height: size }}
      aria-hidden
    >
      <svg width={size * 0.62} height={size * 0.62} viewBox="0 0 24 24">
        <path
          d="M6 19 11.4 6.4a.8.8 0 0 1 1.5 0L18 19h-2.7l-1-2.6H9.8L8.8 19H6Zm3.4-4.8h2.6l-1.3-3.9-1.3 3.9Z"
          fill="currentColor"
        />
      </svg>
    </span>
  )
}

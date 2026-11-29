import { useId } from "react";

export function Logo({ size = 26 }: { size?: number }) {
  // unique per instance: a gradient defined inside a hidden copy (e.g. the sidebar on phones) would not render
  const id = `drix-logo-${useId().replace(/:/g, "")}`;
  return (
    <svg className="brand-mark" width={size} height={size} viewBox="0 0 64 64" aria-hidden>
      <defs>
        <linearGradient id={id} x1="0" y1="0" x2="1" y2="1">
          <stop offset="0" stopColor="#8f80ff" />
          <stop offset="1" stopColor="#6a57f0" />
        </linearGradient>
      </defs>
      <rect width="64" height="64" rx="16" fill={`url(#${id})`} />
      <path d="M21 17v30M21 17h11a15 15 0 0 1 0 30H21" fill="none" stroke="#fff" strokeWidth="6" strokeLinecap="round" strokeLinejoin="round" />
      <circle cx="32" cy="32" r="4.5" fill="#fff" />
    </svg>
  );
}

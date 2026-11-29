import { useId } from "react";

/** Minimal responsive area chart (no dependencies). */
export function AreaChart({ values, height = 120, format = (v: number) => (v < 10 && v % 1 ? v.toFixed(1) : String(Math.round(v))), label }: { values: number[]; height?: number; format?: (v: number) => string; label?: string }) {
  const id = useId();
  const w = 600;
  const pad = { t: 8, r: 8, b: 18, l: 36 };
  const max = Math.max(1, ...values);
  const n = Math.max(values.length, 2);
  const x = (i: number) => pad.l + (i / (n - 1)) * (w - pad.l - pad.r);
  const y = (v: number) => pad.t + (1 - v / max) * (height - pad.t - pad.b);
  const pts = values.map((v, i) => `${x(i)},${y(v)}`).join(" ");
  const area = values.length ? `M${x(0)},${y(0) + (height - pad.b - y(0))} L${pts.replace(/ /g, " L")} L${x(values.length - 1)},${height - pad.b} Z` : "";
  return (
    <svg className="chart" viewBox={`0 0 ${w} ${height}`} preserveAspectRatio="none" style={{ height }} role="img" aria-label={label}>
      <title>{label}</title>
      {[0, 0.5, 1].map((f) => (
        <g key={f}>
          <line className="grid-line" x1={pad.l} x2={w - pad.r} y1={y(max * f)} y2={y(max * f)} />
          <text className="axis" x={pad.l - 6} y={y(max * f) + 3} textAnchor="end">
            {format(max * f)}
          </text>
        </g>
      ))}
      <defs>
        <linearGradient id={`${id}-fill`} x1="0" y1="0" x2="0" y2="1">
          <stop offset="0" style={{ stopColor: "var(--accent)", stopOpacity: 0.32 }} />
          <stop offset="1" style={{ stopColor: "var(--accent)", stopOpacity: 0 }} />
        </linearGradient>
      </defs>
      {values.length > 1 && (
        <>
          <path d={area} fill={`url(#${id}-fill)`} />
          <polyline className="line" points={pts} vectorEffect="non-scaling-stroke" />
        </>
      )}
      <text className="axis" x={pad.l} y={height - 4}>
        {values.length}s ago
      </text>
      <text className="axis" x={w - pad.r} y={height - 4} textAnchor="end">
        now
      </text>
    </svg>
  );
}

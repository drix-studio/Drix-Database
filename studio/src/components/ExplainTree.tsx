import type { PlanNode } from "../lib/api";

function totalNanos(n: PlanNode): number {
  return n.actual?.nanos ?? 0;
}

function Node({ n, root }: { n: PlanNode; root: number }) {
  const ms = n.actual ? n.actual.nanos / 1e6 : null;
  const pct = n.actual && root > 0 ? Math.max(2, (n.actual.nanos / root) * 100) : 0;
  const isScan = n.op.startsWith("Seq Scan");
  const isIndex = n.op.startsWith("Index Scan");
  return (
    <div>
      <div className="plan-node">
        <div className="op">
          {n.op}
          {isIndex && <span className="badge green">index</span>}
          {isScan && <span className="badge">full scan</span>}
          {n.actual && (
            <span className="faint num" style={{ marginLeft: "auto", fontWeight: 400, fontSize: 12 }}>
              {n.actual.rows.toLocaleString("en-US")} rows · {ms!.toFixed(3)} ms
            </span>
          )}
        </div>
        {n.detail.length > 0 && <div className="detail">{n.detail.join("\n")}</div>}
        {n.actual && <div className="plan-bar" style={{ width: `${pct}%` }} />}
      </div>
      {n.children.length > 0 && (
        <div className="plan-children">
          {n.children.map((c, i) => (
            <Node key={i} n={c} root={root} />
          ))}
        </div>
      )}
    </div>
  );
}

export function ExplainTree({ plan }: { plan: PlanNode }) {
  return (
    <div className="plan">
      <Node n={plan} root={totalNanos(plan)} />
    </div>
  );
}

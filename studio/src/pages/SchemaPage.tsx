import { useMemo, useState } from "react";
import { useWorkspace } from "../workspace/workspace";
import { Background, BackgroundVariant, Controls, Handle, Position, ReactFlow, type Edge, type Node, type NodeProps } from "@xyflow/react";
import { Fingerprint, KeyRound, Link2, Network, ShieldCheck, Table2 } from "lucide-react";
import { TopBar } from "../components/Shell";
import { Sheet } from "../components/Dialog";
import { Empty, Spinner } from "../components/ui";
import type { TableInfo } from "../lib/api";
import { useIsMobile, useSchema } from "../lib/hooks";
import { compactNumber } from "../lib/format";

type TableNodeData = { table: TableInfo; fkCols: Set<string>; selected: boolean };

function TableNode({ data }: NodeProps<Node<TableNodeData>>) {
  const t = data.table;
  return (
    <div className={`er-node ${data.selected ? "selected" : ""}`}>
      <div className="er-head">
        <Table2 size={13} color="var(--accent)" />
        <span className="mono">{t.name}</span>
        <span className="grow" />
        {t.rls_enabled && <ShieldCheck size={12} color="var(--green)" />}
        <span className="faint num" style={{ fontWeight: 400, fontSize: 11 }}>
          {compactNumber(t.row_count)}
        </span>
      </div>
      {t.columns.map((c) => (
        <div key={c.name} className="er-col">
          <Handle type="target" position={Position.Left} id={`${c.name}-l`} />
          <span className="k">
            {c.primary_key ? <KeyRound size={11} color="var(--accent)" /> : data.fkCols.has(c.name) ? <Link2 size={11} color="var(--blue)" /> : t.indexes.some((i) => i.unique && i.columns[0] === c.name) ? <Fingerprint size={11} className="faint" /> : null}
          </span>
          <span className="mono" style={{ fontWeight: c.primary_key ? 600 : 400 }}>
            {c.name}
          </span>
          <span className="t">
            {c.type_display.toLowerCase()}
            {!c.nullable && !c.primary_key ? " · nn" : ""}
          </span>
          <Handle type="source" position={Position.Right} id={`${c.name}-r`} />
        </div>
      ))}
    </div>
  );
}

const nodeTypes = { table: TableNode };

function layout(tables: TableInfo[]) {
  const byName = new Map(tables.map((t) => [t.name, t]));
  const level = new Map<string, number>();
  const visit = (t: TableInfo, stack: Set<string>): number => {
    if (level.has(t.name)) return level.get(t.name)!;
    if (stack.has(t.name)) return 0;
    stack.add(t.name);
    let l = 0;
    for (const fk of t.foreign_keys) {
      const p = byName.get(fk.ref_table);
      if (p && p.name !== t.name) l = Math.max(l, visit(p, stack) + 1);
    }
    stack.delete(t.name);
    level.set(t.name, l);
    return l;
  };
  tables.forEach((t) => visit(t, new Set()));
  const cols = new Map<number, TableInfo[]>();
  for (const t of tables) {
    const l = level.get(t.name)!;
    cols.set(l, [...(cols.get(l) ?? []), t]);
  }
  const pos = new Map<string, { x: number; y: number }>();
  for (const [l, ts] of cols) {
    let y = 0;
    ts.sort((a, b) => a.name.localeCompare(b.name));
    for (const t of ts) {
      pos.set(t.name, { x: l * 340, y });
      y += 40 + t.columns.length * 26 + 48;
    }
  }
  return pos;
}

export default function SchemaPage() {
  const schema = useSchema();
  const ws = useWorkspace();
  const mobile = useIsMobile();
  const [selected, setSelected] = useState<string | null>(null);
  const tables = schema.data?.tables ?? [];

  const { nodes, edges } = useMemo(() => {
    const pos = layout(tables);
    const nodes: Node<TableNodeData>[] = tables.map((t) => ({
      id: t.name,
      type: "table",
      position: pos.get(t.name)!,
      data: { table: t, fkCols: new Set(t.foreign_keys.flatMap((f) => f.columns)), selected: t.name === selected },
    }));
    const edges: Edge[] = tables.flatMap((t) =>
      t.foreign_keys.map((fk) => ({
        id: `${t.name}.${fk.name}`,
        source: fk.ref_table,
        sourceHandle: `${fk.ref_columns[0]}-r`,
        target: t.name,
        targetHandle: `${fk.columns[0]}-l`,
        type: "smoothstep",
        style: { stroke: selected && (selected === t.name || selected === fk.ref_table) ? "var(--accent)" : "var(--border-strong)", strokeWidth: 1.5 },
        label: fk.on_delete !== "no action" ? fk.on_delete : undefined,
        labelStyle: { fill: "var(--text-3)", fontSize: 10 },
        labelBgStyle: { fill: "var(--bg)" },
      })),
    );
    return { nodes, edges };
  }, [tables, selected]);

  const sel = tables.find((t) => t.name === selected) ?? null;

  return (
    <>
      <TopBar title="Schema">
        <span className="faint desktop-only" style={{ fontSize: 12 }}>
          {tables.length} tables · {tables.reduce((a, t) => a + t.foreign_keys.length, 0)} relations
        </span>
      </TopBar>
      <div className="page" style={{ overflow: "hidden", display: "flex" }}>
        {schema.isLoading ? (
          <div className="empty grow">
            <Spinner />
          </div>
        ) : tables.length === 0 ? (
          <div className="grow">
            <Empty icon={Network} title="No tables to show">
              Tables and their foreign keys are drawn here as a diagram.
            </Empty>
          </div>
        ) : (
          <div style={{ flex: 1, position: "relative" }}>
            <ReactFlow
              nodes={nodes}
              edges={edges}
              nodeTypes={nodeTypes}
              fitView
              fitViewOptions={{ padding: 0.2, maxZoom: 1 }}
              minZoom={0.15}
              nodesConnectable={false}
              onNodeClick={(_, n) => setSelected(n.id)}
              onNodeDoubleClick={(_, n) => ws.open({ kind: "table", ref: n.id })}
              onPaneClick={() => setSelected(null)}
              proOptions={{ hideAttribution: true }}
            >
              <Background variant={BackgroundVariant.Dots} gap={20} size={1} color="var(--border-strong)" />
              <Controls showInteractive={false} />
            </ReactFlow>
          </div>
        )}
        {sel && !mobile && (
          <aside className="side-panel" style={{ width: 300, overflowY: "auto" }}>
            <TableDetails t={sel} onOpen={() => ws.open({ kind: "table", ref: sel.name })} onPolicies={() => ws.open({ kind: "policies", ref: sel.name })} />
          </aside>
        )}
      </div>
      {mobile && (
        <Sheet open={!!sel} onOpenChange={(o) => !o && setSelected(null)} title={sel?.name ?? ""}>
          {sel && <TableDetails t={sel} onOpen={() => ws.open({ kind: "table", ref: sel.name })} onPolicies={() => ws.open({ kind: "policies", ref: sel.name })} />}
        </Sheet>
      )}
    </>
  );
}

function TableDetails({ t, onOpen, onPolicies }: { t: TableInfo; onOpen: () => void; onPolicies: () => void }) {
  return (
    <div style={{ padding: 16 }} className="stack">
      <div>
        <h3 className="mono" style={{ fontSize: 14 }}>
          {t.name}
        </h3>
        <div className="faint" style={{ fontSize: 12 }}>
          {t.row_count.toLocaleString("en-US")} rows · {t.columns.length} columns
        </div>
      </div>
      <div className="row">
        <button className="btn sm primary" onClick={onOpen}>
          <Table2 size={13} /> Open data
        </button>
        <button className="btn sm" onClick={onPolicies}>
          <ShieldCheck size={13} /> Policies
        </button>
      </div>
      <div>
        <div className="label" style={{ marginBottom: 6 }}>Indexes</div>
        {t.indexes.length === 0 && <div className="faint">None</div>}
        {t.indexes.map((i) => (
          <div key={i.name} className="row" style={{ padding: "3px 0", fontSize: 12 }}>
            <span className="mono grow" style={{ overflow: "hidden", textOverflow: "ellipsis" }}>
              {i.name}
            </span>
            {i.primary ? <span className="badge accent">pk</span> : i.unique ? <span className="badge">unique</span> : null}
          </div>
        ))}
      </div>
      <div>
        <div className="label" style={{ marginBottom: 6 }}>Foreign keys</div>
        {t.foreign_keys.length === 0 && <div className="faint">None</div>}
        {t.foreign_keys.map((f) => (
          <div key={f.name} className="mono" style={{ fontSize: 12, padding: "3px 0" }}>
            {f.columns.join(", ")} → {f.ref_table}({f.ref_columns.join(", ")})
            {f.on_delete !== "no action" && <span className="faint"> on delete {f.on_delete}</span>}
          </div>
        ))}
      </div>
      <div>
        <div className="label" style={{ marginBottom: 6 }}>Security</div>
        <div className="row">
          {t.rls_enabled ? <span className="badge green">RLS enabled</span> : <span className="badge">RLS disabled</span>}
          <span className="faint" style={{ fontSize: 12 }}>
            {t.policies.length} {t.policies.length === 1 ? "policy" : "policies"}
          </span>
        </div>
      </div>
      {t.checks.length > 0 && (
        <div>
          <div className="label" style={{ marginBottom: 6 }}>Checks</div>
          {t.checks.map((c) => (
            <code key={c.name} className="code" style={{ display: "block", marginBottom: 6 }}>
              {c.expr}
            </code>
          ))}
        </div>
      )}
    </div>
  );
}

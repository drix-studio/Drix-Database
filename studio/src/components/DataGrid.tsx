import { useVirtualizer } from "@tanstack/react-virtual";
import { ArrowDown, ArrowUp, KeyRound, Link2 } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import type { DataType } from "../lib/api";
import { cellText } from "../lib/format";
import { isNumericType } from "../lib/sql";

export interface GridColumn {
  name: string;
  type: DataType | null;
  pk?: boolean;
  fk?: string;
}

export interface Sort {
  column: string;
  desc: boolean;
}

interface Props {
  columns: GridColumn[];
  rows: unknown[][];
  sort?: Sort | null;
  onSort?: (s: Sort | null) => void;
  /** Commit an edit; value null means SQL NULL. */
  onEdit?: (row: number, col: number, value: string | null) => Promise<void>;
  selected?: Set<number>;
  onSelectedChange?: (s: Set<number>) => void;
  onEndReached?: () => void;
  rowOffset?: number;
}

const ROW_H = 32;
const IDX_W = 64;

function defaultWidth(c: GridColumn, rows: unknown[][], i: number): number {
  const byType: Partial<Record<DataType, number>> = { bool: 90, int: 110, bigint: 120, float: 130, decimal: 130, uuid: 310, timestamp: 220, date: 120, json: 280 };
  const base = (c.type && byType[c.type]) || 180;
  // widen for long headers or content
  let longest = c.name.length * 8 + 70;
  for (let r = 0; r < Math.min(rows.length, 50); r++) longest = Math.max(longest, cellText(rows[r][i]).length * 7.3 + 24);
  return Math.round(Math.min(Math.max(base, Math.min(longest, 420)), 480));
}

export function DataGrid({ columns, rows, sort, onSort, onEdit, selected, onSelectedChange, onEndReached, rowOffset = 0 }: Props) {
  const scrollRef = useRef<HTMLDivElement>(null);
  const [widths, setWidths] = useState<number[]>([]);
  const [active, setActive] = useState<{ r: number; c: number } | null>(null);
  const [editing, setEditing] = useState<{ r: number; c: number; value: string } | null>(null);
  const [saving, setSaving] = useState(false);

  const colKey = columns.map((c) => c.name).join("\u0000");
  useEffect(() => {
    setWidths(columns.map((c, i) => defaultWidth(c, rows, i)));
    setActive(null);
    setEditing(null);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [colKey]);

  const totalWidth = useMemo(() => IDX_W + widths.reduce((a, b) => a + b, 0), [widths]);

  const virt = useVirtualizer({
    count: rows.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => ROW_H,
    overscan: 24,
  });
  const items = virt.getVirtualItems();

  useEffect(() => {
    const last = items[items.length - 1];
    if (last && last.index >= rows.length - 10) onEndReached?.();
  }, [items, rows.length, onEndReached]);

  function startResize(e: React.PointerEvent, i: number) {
    e.preventDefault();
    e.stopPropagation();
    const startX = e.clientX;
    const start = widths[i];
    const move = (ev: PointerEvent) => {
      setWidths((w) => w.map((x, j) => (j === i ? Math.max(60, start + ev.clientX - startX) : x)));
    };
    const up = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  }

  async function commit(value: string | null) {
    if (!editing || !onEdit) return;
    setSaving(true);
    try {
      await onEdit(editing.r, editing.c, value);
      setEditing(null);
      scrollRef.current?.focus();
    } catch {
      /* the caller shows the error; keep the editor open */
    } finally {
      setSaving(false);
    }
  }

  function beginEdit(r: number, c: number) {
    if (!onEdit) return;
    const v = rows[r]?.[c];
    setEditing({ r, c, value: v === null || v === undefined ? "" : typeof v === "object" ? JSON.stringify(v) : String(v) });
  }

  function onKeyDown(e: React.KeyboardEvent) {
    if (editing || !active) return;
    const { r, c } = active;
    const move = (dr: number, dc: number) => {
      const nr = Math.max(0, Math.min(rows.length - 1, r + dr));
      const nc = Math.max(0, Math.min(columns.length - 1, c + dc));
      setActive({ r: nr, c: nc });
      virt.scrollToIndex(nr, { align: "auto" });
      e.preventDefault();
    };
    if (e.key === "ArrowDown") move(1, 0);
    else if (e.key === "ArrowUp") move(-1, 0);
    else if (e.key === "ArrowLeft") move(0, -1);
    else if (e.key === "ArrowRight" || e.key === "Tab") move(0, e.shiftKey ? -1 : 1);
    else if (e.key === "Enter" || e.key === "F2") {
      e.preventDefault();
      beginEdit(r, c);
    } else if (e.key === "Escape") setActive(null);
    else if ((e.metaKey || e.ctrlKey) && e.key === "c") {
      navigator.clipboard?.writeText(cellText(rows[r]?.[c]));
    }
  }

  const toggleRow = (i: number) => {
    if (!onSelectedChange || !selected) return;
    const s = new Set(selected);
    if (s.has(i)) s.delete(i);
    else s.add(i);
    onSelectedChange(s);
  };

  return (
    <div className="grid-wrap" ref={scrollRef} tabIndex={0} onKeyDown={onKeyDown} aria-label="Data grid" role="grid" aria-rowcount={rows.length}>
      <div className="grid" style={{ width: totalWidth, height: virt.getTotalSize() + 34 }}>
        <div className="grid-head" style={{ width: totalWidth }} role="row">
          <div className="gh idx" style={{ width: IDX_W }}>
            {onSelectedChange && (
              <input
                type="checkbox"
                className="checkbox"
                aria-label="Select all rows"
                checked={!!selected && selected.size > 0 && selected.size === rows.length}
                onChange={(e) => onSelectedChange(e.target.checked ? new Set(rows.map((_, i) => i)) : new Set())}
              />
            )}
          </div>
          {columns.map((c, i) => {
            const isSorted = sort?.column === c.name;
            return (
              <div
                key={c.name + i}
                role="columnheader"
                className={`gh ${onSort ? "sortable" : ""}`}
                style={{ width: widths[i] }}
                title={c.fk ? `references ${c.fk}` : undefined}
                onClick={() => {
                  if (!onSort) return;
                  if (!isSorted) onSort({ column: c.name, desc: false });
                  else if (!sort!.desc) onSort({ column: c.name, desc: true });
                  else onSort(null);
                }}
              >
                {c.pk && <KeyRound size={11} className="key" />}
                {c.fk && <Link2 size={11} className="key" style={{ color: "var(--blue)" }} />}
                <span style={{ overflow: "hidden", textOverflow: "ellipsis" }}>{c.name}</span>
                {c.type && <span className="type">{c.type}</span>}
                {isSorted && (sort!.desc ? <ArrowDown size={12} /> : <ArrowUp size={12} />)}
                <span className="resize" onPointerDown={(e) => startResize(e, i)} onClick={(e) => e.stopPropagation()} />
              </div>
            );
          })}
        </div>
        {items.map((vr) => {
          const r = vr.index;
          const row = rows[r];
          const isSel = selected?.has(r);
          return (
            <div key={vr.key} className={`grid-row ${isSel ? "selected" : ""}`} style={{ top: vr.start + 34, width: totalWidth }} role="row">
              <div className="gc idx" style={{ width: IDX_W }} onClick={() => toggleRow(r)}>
                {onSelectedChange && <input type="checkbox" className="checkbox" checked={!!isSel} onChange={() => toggleRow(r)} onClick={(e) => e.stopPropagation()} aria-label={`Select row ${r + 1}`} />}
                {rowOffset + r + 1}
              </div>
              {columns.map((c, ci) => {
                const v = row?.[ci];
                const isEditing = editing?.r === r && editing.c === ci;
                const isActive = active?.r === r && active.c === ci;
                if (isEditing) {
                  return (
                    <div key={ci} className="gc editing" style={{ width: widths[ci] }}>
                      <input
                        autoFocus
                        disabled={saving}
                        value={editing.value}
                        placeholder="NULL"
                        onChange={(e) => setEditing({ ...editing, value: e.target.value })}
                        onKeyDown={(e) => {
                          if (e.key === "Enter") {
                            e.preventDefault();
                            commit(e.shiftKey && editing.value === "" ? null : editing.value);
                          } else if (e.key === "Escape") {
                            setEditing(null);
                            scrollRef.current?.focus();
                          } else if (e.key === "Backspace" && (e.metaKey || e.ctrlKey)) {
                            e.preventDefault();
                            commit(null);
                          }
                        }}
                        onBlur={() => !saving && setEditing(null)}
                        title="Enter to save · Shift+Enter on empty or Ctrl/⌘+Backspace sets NULL · Esc to cancel"
                      />
                    </div>
                  );
                }
                let cls = "gc";
                if (v === null || v === undefined) cls += " null";
                else if (v === true) cls += " bool-true";
                else if (v === false) cls += " bool-false";
                else if (isNumericType(c.type)) cls += " num";
                return (
                  <div
                    key={ci}
                    role="gridcell"
                    className={cls}
                    style={{ width: widths[ci], outline: isActive ? "2px solid var(--accent-line)" : undefined, outlineOffset: -2 }}
                    onClick={() => setActive({ r, c: ci })}
                    onDoubleClick={() => beginEdit(r, ci)}
                    title={typeof v === "string" && v.length > 40 ? v.slice(0, 500) : undefined}
                  >
                    {cellText(v)}
                  </div>
                );
              })}
            </div>
          );
        })}
      </div>
    </div>
  );
}

/** Phone layout: one card per row. */
export function RowCards({ columns, rows, onOpen }: { columns: GridColumn[]; rows: unknown[][]; onOpen?: (i: number) => void }) {
  return (
    <div className="row-cards">
      {rows.map((r, i) => (
        <div key={i} className="row-card" onClick={() => onOpen?.(i)} role={onOpen ? "button" : undefined}>
          <dl>
            {columns.slice(0, 8).map((c, ci) => (
              <div key={ci} style={{ display: "contents" }}>
                <dt>{c.name}</dt>
                <dd className={r[ci] === null ? "faint" : ""}>{cellText(r[ci])}</dd>
              </div>
            ))}
          </dl>
          {columns.length > 8 && <div className="faint" style={{ fontSize: 12, marginTop: 6 }}>+{columns.length - 8} more columns</div>}
        </div>
      ))}
    </div>
  );
}

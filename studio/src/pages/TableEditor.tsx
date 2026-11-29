import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { ReactNode } from "react";
import { useTab, useTabStatus, useWorkspace } from "../workspace/workspace";
import { useQueryClient } from "@tanstack/react-query";
import * as DM from "@radix-ui/react-dropdown-menu";
import {
  Check, ChevronDown, Code2, Columns3, KeyRound, Copy, Download, Filter, MoreHorizontal, Pencil, Plus, Radio, RefreshCw, ShieldCheck, Table2, Trash2, X,
} from "lucide-react";
import { DataGrid, RowCards, type GridColumn, type Sort } from "../components/DataGrid";
import { Drawer } from "../components/Dialog";
import { ConfirmDialog } from "../components/Confirm";
import { useToast } from "../components/Toast";
import { Empty, Skeleton, Spinner, Switch, Tip } from "../components/ui";
import { queryRows, runSql, type ColumnInfo, type TableInfo } from "../lib/api";
import { download, formatNumber, toCsv } from "../lib/format";
import { useIsMobile, useRealtime, useSchema } from "../lib/hooks";
import { quoteIdent, quoteLiteral, SQL_TYPES, toSqlLiteral } from "../lib/sql";
import { useAuth } from "../auth/AuthContext";

const PAGE = 200;

interface FilterDef {
  id: number;
  column: string;
  op: string;
  value: string;
}

const OPS = [
  { op: "=", label: "equals" },
  { op: "<>", label: "not equal" },
  { op: ">", label: "greater than" },
  { op: "<", label: "less than" },
  { op: "ILIKE", label: "contains" },
  { op: "IS NULL", label: "is null" },
  { op: "IS NOT NULL", label: "is not null" },
];

function filterSql(f: FilterDef): string {
  const c = quoteIdent(f.column);
  if (f.op === "IS NULL" || f.op === "IS NOT NULL") return `${c} ${f.op}`;
  if (f.op === "ILIKE") return `${c}::text ILIKE ${quoteLiteral(`%${f.value}%`)}`;
  return `${c} ${f.op} ${quoteLiteral(f.value)}`;
}

function whereFor(t: TableInfo, row: unknown[]): string {
  return t.primary_key
    .map((k) => {
      const i = t.columns.findIndex((c) => c.name === k);
      return `${quoteIdent(k)} = ${toSqlLiteral(row[i], t.columns[i].type)}`;
    })
    .join(" AND ");
}

export default function TableTab() {
  const { tab } = useTab();
  const schema = useSchema();
  const table = schema.data?.tables.find((t) => t.name === tab.ref) ?? null;
  if (schema.isLoading) {
    return (
      <div style={{ padding: 16 }} className="stack">
        {Array.from({ length: 8 }).map((_, i) => (
          <Skeleton key={i} h={18} />
        ))}
      </div>
    );
  }
  if (!table) {
    return (
      <Empty icon={Table2} title={`Table "${tab.ref}" not found`}>
        It may have been dropped or renamed, or you don't have access to it.
      </Empty>
    );
  }
  return <TableView key={table.name} table={table} />;
}

function TableView({ table }: { table: TableInfo }) {
  const toast = useToast();
  const qc = useQueryClient();
  const ws = useWorkspace();
  const mobile = useIsMobile();
  const { user } = useAuth();
  const [rows, setRows] = useState<unknown[][]>([]);
  const [total, setTotal] = useState<number | null>(null);
  const [loading, setLoading] = useState(true);
  const [loadingMore, setLoadingMore] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [sort, setSort] = useState<Sort | null>(null);
  const [filters, setFilters] = useState<FilterDef[]>([]);
  const [selected, setSelected] = useState<Set<number>>(new Set());
  const [live, setLive] = useState(true);
  const [rowSheet, setRowSheet] = useState<{ mode: "insert" } | { mode: "edit"; index: number } | null>(null);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [confirmDrop, setConfirmDrop] = useState(false);
  const [addColumn, setAddColumn] = useState(false);
  const hasPk = table.primary_key.length > 0;
  const reqId = useRef(0);

  const columns: GridColumn[] = useMemo(
    () =>
      table.columns.map((c) => ({
        name: c.name,
        type: c.type,
        pk: c.primary_key,
        fk: table.foreign_keys.find((f) => f.columns.includes(c.name))?.ref_table,
      })),
    [table],
  );

  const baseSql = useMemo(() => {
    let s = `FROM ${quoteIdent(table.name)}`;
    const valid = filters.filter((f) => f.op.startsWith("IS") || f.value !== "");
    if (valid.length) s += ` WHERE ${valid.map(filterSql).join(" AND ")}`;
    return s;
  }, [table.name, filters]);

  const orderSql = useMemo(() => {
    if (sort) return ` ORDER BY ${quoteIdent(sort.column)}${sort.desc ? " DESC" : ""}`;
    if (hasPk) return ` ORDER BY ${table.primary_key.map(quoteIdent).join(", ")}`;
    return "";
  }, [sort, hasPk, table.primary_key]);

  const load = useCallback(async () => {
    const id = ++reqId.current;
    setLoading(true);
    setError(null);
    try {
      const res = await runSql(`SELECT * ${baseSql}${orderSql} LIMIT ${PAGE}; SELECT count(*) ${baseSql}`, { silent: true });
      if (id !== reqId.current) return;
      const [data, count] = res.results;
      setRows(data.kind === "rows" ? data.rows : []);
      setTotal(count.kind === "rows" ? Number(count.rows[0][0]) : null);
      setSelected(new Set());
    } catch (e) {
      if (id === reqId.current) setError((e as Error).message);
    } finally {
      if (id === reqId.current) setLoading(false);
    }
  }, [baseSql, orderSql]);

  useEffect(() => {
    load();
  }, [load]);

  const loadMore = useCallback(async () => {
    if (loadingMore || loading || total === null || rows.length >= total) return;
    setLoadingMore(true);
    try {
      const { rows: more } = await queryRows(`SELECT * ${baseSql}${orderSql} LIMIT ${PAGE} OFFSET ${rows.length}`);
      setRows((r) => [...r, ...more.map((o) => table.columns.map((c) => (o as Record<string, unknown>)[c.name]))]);
    } catch (e) {
      toast.error("Could not load more rows", (e as Error).message);
    } finally {
      setLoadingMore(false);
    }
  }, [loadingMore, loading, total, rows.length, baseSql, orderSql, table.columns, toast]);

  // live updates
  useRealtime(
    table.name,
    (m) => {
      const toRow = (o: Record<string, unknown> | null) => (o ? table.columns.map((c) => o[c.name]) : null);
      const pkIdx = table.primary_key.map((k) => table.columns.findIndex((c) => c.name === k));
      const same = (a: unknown[], b: unknown[]) => pkIdx.every((i) => JSON.stringify(a[i]) === JSON.stringify(b[i]));
      if (!hasPk) return;
      if (m.op === "INSERT" && m.new) {
        const r = toRow(m.new)!;
        setRows((rows) => (rows.some((x) => same(x, r)) ? rows : [...rows, r]));
        setTotal((t) => (t === null ? t : t + 1));
      } else if (m.op === "UPDATE" && m.new && m.old) {
        const o = toRow(m.old)!;
        const n = toRow(m.new)!;
        setRows((rows) => rows.map((x) => (same(x, o) ? n : x)));
      } else if (m.op === "DELETE" && m.old) {
        const o = toRow(m.old)!;
        setRows((rows) => rows.filter((x) => !same(x, o)));
        setTotal((t) => (t === null ? t : Math.max(0, t - 1)));
      }
    },
    live,
  );

  async function editCell(r: number, c: number, value: string | null) {
    const col = table.columns[c];
    const row = rows[r];
    const sql = `UPDATE ${quoteIdent(table.name)} SET ${quoteIdent(col.name)} = ${value === null ? "NULL" : toSqlLiteral(value, col.type)} WHERE ${whereFor(table, row)} RETURNING *`;
    try {
      const { rows: updated } = await queryRows(sql);
      if (updated[0]) {
        const n = table.columns.map((cc) => (updated[0] as Record<string, unknown>)[cc.name]);
        setRows((rs) => rs.map((x, i) => (i === r ? n : x)));
      }
    } catch (e) {
      toast.error("Update failed", (e as Error).message);
      throw e;
    }
  }

  async function deleteSelected() {
    const idx = [...selected];
    const where = idx.map((i) => `(${whereFor(table, rows[i])})`).join(" OR ");
    try {
      const res = await runSql(`DELETE FROM ${quoteIdent(table.name)} WHERE ${where}`);
      const n = res.results[0].kind === "command" ? res.results[0].rows_affected : 0;
      toast.success(`Deleted ${n} row${n === 1 ? "" : "s"}`);
      load();
      qc.invalidateQueries({ queryKey: ["schema"] });
    } catch (e) {
      toast.error("Delete failed", (e as Error).message);
    }
  }

  const canWrite = hasPk;
  useTabStatus(
    total === null
      ? null
      : `${table.name} · ${formatNumber(rows.length)} of ${formatNumber(total)} rows${selected.size ? ` · ${selected.size} selected` : ""}${loadingMore ? " · loading…" : ""}${canWrite ? " · double-click a cell to edit" : ""}`,
  );
  const csv = () => download(`${table.name}.csv`, toCsv(table.columns.map((c) => c.name), rows), "text/csv");

  return (
    <>
      <div className="toolbar">
        {!mobile && (
          <span className="vt-title">
            <Table2 size={15} color="var(--blue)" />
            <strong className="mono">{table.name}</strong>
            {table.rls_enabled ? <span className="badge green">RLS</span> : <span className="badge">RLS off</span>}
          </span>
        )}
        <FilterMenu columns={table.columns} onAdd={(f) => setFilters((fs) => [...fs, f])} />
        {filters.map((f) => (
          <span key={f.id} className="filter-chip mono">
            {f.column} {OPS.find((o) => o.op === f.op)?.label} {!f.op.startsWith("IS") && <strong>{f.value}</strong>}
            <button onClick={() => setFilters((fs) => fs.filter((x) => x.id !== f.id))} aria-label="Remove filter">
              <X size={12} />
            </button>
          </span>
        ))}
        <span className="grow" />
        <Tip content={live ? "Live updates on" : "Live updates off"}>
          <button className={`btn ghost sm ${live ? "" : "faint"}`} onClick={() => setLive(!live)} aria-pressed={live}>
            <Radio size={13} color={live ? "var(--green)" : undefined} /> {!mobile && "Live"}
          </button>
        </Tip>
        <Tip content="Refresh">
          <button className="btn ghost sm icon" onClick={load} aria-label="Refresh">
            <RefreshCw size={13} className={loading ? "spin" : ""} />
          </button>
        </Tip>
        {selected.size > 0 && (
          <button className="btn sm danger" onClick={() => setConfirmDelete(true)}>
            <Trash2 size={13} /> Delete {selected.size}
          </button>
        )}
        {!mobile && (
          <Tip content="Query this table in a new tab">
            <button className="btn sm" onClick={() => ws.newQuery(`SELECT *\nFROM ${quoteIdent(table.name)}\nLIMIT 100;`, table.name)}>
              <Code2 size={13} /> Query
            </button>
          </Tip>
        )}
        <button className="btn sm primary" onClick={() => setRowSheet({ mode: "insert" })}>
          <Plus size={13} /> {mobile ? "Row" : "Insert row"}
        </button>
        <DM.Root>
          <DM.Trigger asChild>
            <button className="btn sm icon" aria-label="More actions">
              <MoreHorizontal size={14} />
            </button>
          </DM.Trigger>
          <DM.Portal>
            <DM.Content className="menu" align="end" sideOffset={4}>
              <DM.Item className="menu-item" onSelect={csv}>
                <Download size={14} /> Export loaded rows as CSV
              </DM.Item>
              <DM.Item className="menu-item" onSelect={() => navigator.clipboard?.writeText(`SELECT * FROM ${quoteIdent(table.name)} LIMIT 100;`)}>
                <Copy size={14} /> Copy SELECT statement
              </DM.Item>
              {user?.superuser && (
                <>
                  <DM.Item className="menu-item" onSelect={() => setAddColumn(true)}>
                    <Columns3 size={14} /> Add column
                  </DM.Item>
                  <DM.Item className="menu-item" onSelect={() => ws.open({ kind: "policies", ref: table.name })}>
                    <ShieldCheck size={14} /> Row level security
                  </DM.Item>
                  <DM.Separator className="menu-sep" />
                  <DM.Item className="menu-item danger" onSelect={() => setConfirmDrop(true)}>
                    <Trash2 size={14} /> Drop table
                  </DM.Item>
                </>
              )}
            </DM.Content>
          </DM.Portal>
        </DM.Root>
      </div>

      {!hasPk && (
        <div className="callout warn" style={{ margin: "8px 12px 0", fontSize: 12 }}>
          This table has no primary key, so rows can't be edited or deleted from the grid. Add one with SQL to enable editing.
        </div>
      )}

      {error ? (
        <div style={{ padding: 16 }}>
          <div className="callout danger">{error}</div>
        </div>
      ) : loading && rows.length === 0 ? (
        <div style={{ padding: 16 }} className="stack">
          {Array.from({ length: 8 }).map((_, i) => (
            <Skeleton key={i} h={18} />
          ))}
        </div>
      ) : rows.length === 0 ? (
        <Empty icon={Table2} title={filters.length ? "No rows match your filters" : "This table is empty"} action={<button className="btn" onClick={() => setRowSheet({ mode: "insert" })}><Plus size={14} /> Insert row</button>}>
          {filters.length ? "Try removing a filter." : "Insert a row, use the REST API, or run an INSERT in the SQL editor."}
        </Empty>
      ) : mobile ? (
        <div style={{ overflow: "auto", flex: 1 }}>
          <RowCards columns={columns} rows={rows} onOpen={canWrite ? (i) => setRowSheet({ mode: "edit", index: i }) : undefined} />
          {total !== null && rows.length < total && (
            <div style={{ padding: "0 12px 16px" }}>
              <button className="btn" style={{ width: "100%" }} onClick={loadMore} disabled={loadingMore}>
                {loadingMore ? "Loading…" : `Load more (${formatNumber(total - rows.length)} left)`}
              </button>
            </div>
          )}
        </div>
      ) : (
        <DataGrid
          columns={columns}
          rows={rows}
          sort={sort}
          onSort={setSort}
          onEdit={canWrite ? editCell : undefined}
          selected={canWrite ? selected : undefined}
          onSelectedChange={canWrite ? setSelected : undefined}
          onEndReached={loadMore}
        />
      )}

      {mobile && <div className="statusbar">
        <span className="num">
          {total === null ? "–" : `${formatNumber(rows.length)} of ${formatNumber(total)} rows`}
        </span>
        {loadingMore && <Spinner />}
        <span className="grow" />
      </div>}

      <RowSheet
        table={table}
        state={rowSheet}
        row={rowSheet?.mode === "edit" ? rows[rowSheet.index] : undefined}
        onClose={() => setRowSheet(null)}
        onSaved={(row, mode, index) => {
          if (mode === "insert") {
            // the realtime feed may already have delivered this row
            const pkIdx = table.primary_key.map((k) => table.columns.findIndex((c) => c.name === k));
            const same = (x: unknown[]) => hasPk && pkIdx.every((i) => JSON.stringify(x[i]) === JSON.stringify(row[i]));
            if (rows.some(same)) setRows((r) => r.map((x) => (same(x) ? row : x)));
            else {
              setRows((r) => (r.some(same) ? r : [...r, row]));
              setTotal((t) => (t === null ? t : t + 1));
            }
          } else if (index !== undefined) setRows((r) => r.map((x, i) => (i === index ? row : x)));
          qc.invalidateQueries({ queryKey: ["schema"] });
        }}
        onDeleted={() => {
          load();
          qc.invalidateQueries({ queryKey: ["schema"] });
        }}
      />
      <ConfirmDialog open={confirmDelete} onOpenChange={setConfirmDelete} title={`Delete ${selected.size} row${selected.size === 1 ? "" : "s"}?`} danger confirmLabel="Delete" onConfirm={deleteSelected}>
        <p className="muted" style={{ margin: 0 }}>
          This permanently deletes the selected rows from <span className="inline-code">{table.name}</span>. Foreign keys with ON DELETE CASCADE also delete related rows.
        </p>
      </ConfirmDialog>
      <ConfirmDialog
        open={confirmDrop}
        onOpenChange={setConfirmDrop}
        title={`Drop table ${table.name}?`}
        danger
        confirmLabel="Drop table"
        requireText={table.name}
        onConfirm={async () => {
          try {
            await runSql(`DROP TABLE ${quoteIdent(table.name)}`);
            toast.success(`Dropped ${table.name}`);
            ws.closeWhere((t) => (t.kind === "table" || t.kind === "policies") && t.ref === table.name);
            await qc.invalidateQueries({ queryKey: ["schema"] });
          } catch (e) {
            toast.error("Could not drop table", (e as Error).message);
          }
        }}
      >
        <div className="callout danger">All {formatNumber(table.row_count)} rows, indexes and policies of this table will be deleted. This can't be undone unless you have a backup.</div>
      </ConfirmDialog>
      <AddColumnDialog table={table} open={addColumn} onOpenChange={setAddColumn} onDone={load} />
    </>
  );
}

function FilterMenu({ columns, onAdd }: { columns: ColumnInfo[]; onAdd: (f: FilterDef) => void }) {
  const [open, setOpen] = useState(false);
  const [column, setColumn] = useState(columns[0]?.name ?? "");
  const [op, setOp] = useState("=");
  const [value, setValue] = useState("");
  return (
    <DM.Root open={open} onOpenChange={setOpen}>
      <DM.Trigger asChild>
        <button className="btn sm">
          <Filter size={13} /> Filter <ChevronDown size={12} />
        </button>
      </DM.Trigger>
      <DM.Portal>
        <DM.Content className="menu" align="start" sideOffset={4} style={{ padding: 10, width: 300 }} onKeyDown={(e) => e.stopPropagation()}>
          <form
            className="stack"
            style={{ gap: 8 }}
            onSubmit={(e) => {
              e.preventDefault();
              onAdd({ id: Date.now(), column, op, value });
              setValue("");
              setOpen(false);
            }}
          >
            <select className="select" value={column} onChange={(e) => setColumn(e.target.value)} aria-label="Column">
              {columns.map((c) => (
                <option key={c.name} value={c.name}>
                  {c.name}
                </option>
              ))}
            </select>
            <select className="select" value={op} onChange={(e) => setOp(e.target.value)} aria-label="Operator">
              {OPS.map((o) => (
                <option key={o.op} value={o.op}>
                  {o.label}
                </option>
              ))}
            </select>
            {!op.startsWith("IS") && <input className="input" placeholder="Value" value={value} onChange={(e) => setValue(e.target.value)} autoFocus />}
            <button className="btn primary sm">Apply filter</button>
          </form>
        </DM.Content>
      </DM.Portal>
    </DM.Root>
  );
}

function RowSheet({
  table,
  state,
  row,
  onClose,
  onSaved,
  onDeleted,
}: {
  table: TableInfo;
  state: { mode: "insert" } | { mode: "edit"; index: number } | null;
  row?: unknown[];
  onClose: () => void;
  onSaved: (row: unknown[], mode: "insert" | "edit", index?: number) => void;
  onDeleted: () => void;
}) {
  const toast = useToast();
  const [values, setValues] = useState<Record<string, string>>({});
  const [nulls, setNulls] = useState<Record<string, boolean>>({});
  const [busy, setBusy] = useState(false);
  const editing = state?.mode === "edit";

  useEffect(() => {
    if (!state) return;
    const v: Record<string, string> = {};
    const n: Record<string, boolean> = {};
    table.columns.forEach((c, i) => {
      const x = row?.[i];
      if (editing) {
        n[c.name] = x === null || x === undefined;
        v[c.name] = x === null || x === undefined ? "" : typeof x === "object" ? JSON.stringify(x, null, 2) : String(x);
      } else {
        v[c.name] = "";
        n[c.name] = false;
      }
    });
    setValues(v);
    setNulls(n);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [state]);

  async function save() {
    setBusy(true);
    try {
      let sql: string;
      if (editing) {
        const sets = table.columns
          .map((c, i) => {
            const orig = row?.[i];
            const origStr = orig === null || orig === undefined ? null : typeof orig === "object" ? JSON.stringify(orig, null, 2) : String(orig);
            const now = nulls[c.name] ? null : values[c.name];
            if (now === origStr) return null;
            return `${quoteIdent(c.name)} = ${now === null ? "NULL" : toSqlLiteral(now, c.type)}`;
          })
          .filter(Boolean);
        if (!sets.length) {
          onClose();
          return;
        }
        sql = `UPDATE ${quoteIdent(table.name)} SET ${sets.join(", ")} WHERE ${whereFor(table, row!)} RETURNING *`;
      } else {
        const cols = table.columns.filter((c) => nulls[c.name] || values[c.name] !== "");
        sql = cols.length
          ? `INSERT INTO ${quoteIdent(table.name)} (${cols.map((c) => quoteIdent(c.name)).join(", ")}) VALUES (${cols
              .map((c) => (nulls[c.name] ? "NULL" : toSqlLiteral(values[c.name], c.type)))
              .join(", ")}) RETURNING *`
          : `INSERT INTO ${quoteIdent(table.name)} DEFAULT VALUES RETURNING *`;
      }
      const { rows } = await queryRows(sql);
      const r = rows[0] as Record<string, unknown> | undefined;
      if (r) onSaved(table.columns.map((c) => r[c.name]), editing ? "edit" : "insert", editing ? (state as { index: number }).index : undefined);
      toast.success(editing ? "Row updated" : "Row inserted");
      onClose();
    } catch (e) {
      toast.error(editing ? "Update failed" : "Insert failed", (e as Error).message);
    } finally {
      setBusy(false);
    }
  }

  async function remove() {
    if (!row) return;
    setBusy(true);
    try {
      await runSql(`DELETE FROM ${quoteIdent(table.name)} WHERE ${whereFor(table, row)}`);
      toast.success("Row deleted");
      onDeleted();
      onClose();
    } catch (e) {
      toast.error("Delete failed", (e as Error).message);
    } finally {
      setBusy(false);
    }
  }

  return (
    <Drawer
      open={!!state}
      onOpenChange={(o) => !o && onClose()}
      width={520}
      icon={editing ? <Pencil size={16} /> : <Plus size={17} />}
      title={editing ? "Edit row" : "Insert row"}
      description={<span className="mono">{table.name}</span>}
      footer={
        <>
          {editing && (
            <button className="btn danger" onClick={remove} disabled={busy} style={{ marginRight: "auto" }}>
              <Trash2 size={14} /> Delete
            </button>
          )}
          <button className="btn" onClick={onClose}>
            Cancel
          </button>
          <button className="btn primary" onClick={save} disabled={busy}>
            {busy ? "Saving…" : editing ? "Save changes" : "Insert row"}
          </button>
        </>
      }
    >
      {table.columns.map((c, ci) => {
        const auto = c.serial || (c.default && !editing);
        const focusMe = ci === table.columns.findIndex((x) => !x.serial && !(x.default && !editing)) || undefined;
        return (
          <div className="field" key={c.name}>
            <label className="row">
              <span className="mono" style={{ color: "var(--text)" }}>{c.name}</span>
              <span className="badge mono">{c.type_display}</span>
              {c.primary_key && <span className="badge accent">primary key</span>}
              <span className="grow" />
              {c.nullable && (
                <span className="row faint" style={{ fontSize: 12, gap: 6 }}>
                  NULL <Switch checked={!!nulls[c.name]} onChange={(v) => setNulls({ ...nulls, [c.name]: v })} label={`${c.name} is NULL`} />
                </span>
              )}
            </label>
            {c.type === "bool" ? (
              <select className="select" disabled={nulls[c.name]} value={values[c.name] ?? ""} onChange={(e) => setValues({ ...values, [c.name]: e.target.value })}>
                <option value="">{auto ? `Default (${c.default})` : "—"}</option>
                <option value="true">true</option>
                <option value="false">false</option>
              </select>
            ) : c.type === "json" ? (
              <textarea data-autofocus={focusMe} className="textarea" rows={4} disabled={nulls[c.name]} value={values[c.name] ?? ""} placeholder={auto ? `Default: ${c.default}` : '{"key": "value"}'} onChange={(e) => setValues({ ...values, [c.name]: e.target.value })} />
            ) : (
              <input
                data-autofocus={focusMe}
                className="input mono"
                disabled={nulls[c.name]}
                value={values[c.name] ?? ""}
                placeholder={nulls[c.name] ? "NULL" : c.serial ? "Generated automatically" : c.default && !editing ? `Default: ${c.default}` : c.type_display}
                onChange={(e) => setValues({ ...values, [c.name]: e.target.value })}
                inputMode={c.type === "int" || c.type === "bigint" ? "numeric" : c.type === "float" || c.type === "decimal" ? "decimal" : undefined}
              />
            )}
          </div>
        );
      })}
    </Drawer>
  );
}

interface ColDraft {
  key: number;
  name: string;
  type: string;
  nullable: boolean;
  pk: boolean;
  unique: boolean;
  default: string;
}

function columnSql(c: ColDraft) {
  let s = `  ${quoteIdent(c.name)} ${c.type}`;
  if (c.pk) s += " PRIMARY KEY";
  else {
    if (!c.nullable) s += " NOT NULL";
    if (c.unique) s += " UNIQUE";
  }
  if (c.default.trim()) s += ` DEFAULT ${c.default.trim()}`;
  return s;
}

const IDENT = /^[A-Za-z_][A-Za-z0-9_]*$/;
let colKey = 100;
const draft = (p: Partial<ColDraft>): ColDraft => ({ key: ++colKey, name: "", type: "TEXT", nullable: true, pk: false, unique: false, default: "", ...p });

const PRESETS: { label: string; hint: string; col: Partial<ColDraft> }[] = [
  { label: "id", hint: "Auto-incrementing primary key", col: { name: "id", type: "BIGSERIAL", pk: true, nullable: false } },
  { label: "uuid id", hint: "Random UUID primary key", col: { name: "id", type: "UUID", pk: true, nullable: false, default: "gen_random_uuid()" } },
  { label: "created_at", hint: "Set when the row is inserted", col: { name: "created_at", type: "TIMESTAMP", nullable: false, default: "now()" } },
  { label: "updated_at", hint: "Timestamp you update yourself", col: { name: "updated_at", type: "TIMESTAMP", default: "now()" } },
  { label: "owner", hint: "Name of the user who inserted the row", col: { name: "owner", type: "TEXT", nullable: false, default: "current_user" } },
];

function ChipToggle({ on, onChange, disabled, children, title }: { on: boolean; onChange: (v: boolean) => void; disabled?: boolean; children: ReactNode; title?: string }) {
  return (
    <button type="button" className="chip-toggle" aria-pressed={on} disabled={disabled} onClick={() => onChange(!on)} title={title}>
      {on && <Check size={11} />}
      {children}
    </button>
  );
}

function ColumnCard({ c, onChange, onRemove, onPk, autoFocus }: { c: ColDraft; onChange: (p: Partial<ColDraft>) => void; onRemove: () => void; onPk: (v: boolean) => void; autoFocus?: boolean }) {
  const bad = c.name.trim() !== "" && !IDENT.test(c.name.trim());
  return (
    <div className="col-card">
      <div className="col-main">
        <input
          className={`input mono${bad ? " invalid" : ""}`}
          placeholder="column_name"
          value={c.name}
          onChange={(e) => onChange({ name: e.target.value })}
          aria-label="Column name"
          autoFocus={autoFocus}
        />
        <select className="select mono" value={c.type} onChange={(e) => onChange({ type: e.target.value })} aria-label="Column type">
          {SQL_TYPES.map((t) => (
            <option key={t}>{t}</option>
          ))}
        </select>
        <button className="btn ghost sm icon" onClick={onRemove} aria-label="Remove column">
          <X size={14} />
        </button>
      </div>
      <div className="col-opts">
        <ChipToggle on={c.pk} onChange={onPk} title="Primary key">
          <KeyRound size={11} /> Primary
        </ChipToggle>
        <ChipToggle on={c.nullable && !c.pk} disabled={c.pk} onChange={(v) => onChange({ nullable: v })}>
          Nullable
        </ChipToggle>
        <ChipToggle on={c.unique || c.pk} disabled={c.pk} onChange={(v) => onChange({ unique: v })}>
          Unique
        </ChipToggle>
        <input className="input mono col-default" placeholder="default value or expression" value={c.default} onChange={(e) => onChange({ default: e.target.value })} aria-label="Default" />
      </div>
    </div>
  );
}

export function CreateTableDialog({ open, onOpenChange, onCreated }: { open: boolean; onOpenChange: (o: boolean) => void; onCreated: (name: string) => void }) {
  const toast = useToast();
  const qc = useQueryClient();
  const [name, setName] = useState("");
  const [rls, setRls] = useState(true);
  const [grant, setGrant] = useState(true);
  const [ownerPolicy, setOwnerPolicy] = useState(false);
  const [busy, setBusy] = useState(false);
  const [cols, setCols] = useState<ColDraft[]>([]);
  const [focusKey, setFocusKey] = useState<number | null>(null);

  useEffect(() => {
    if (open) {
      setName("");
      setRls(true);
      setGrant(true);
      setOwnerPolicy(false);
      setFocusKey(null);
      setCols([draft(PRESETS[0].col), draft(PRESETS[2].col)]);
    }
  }, [open]);

  const hasOwner = cols.some((c) => c.name.trim() === "owner");
  const tname = name.trim();
  const named = cols.filter((c) => c.name.trim());
  const dupes = new Set(named.map((c) => c.name.trim()).filter((n, i, a) => a.indexOf(n) !== i));
  const problems = [
    !tname ? "Give the table a name" : !IDENT.test(tname) ? "Table names use letters, digits and _" : null,
    named.length === 0 ? "Add at least one column" : null,
    named.some((c) => !IDENT.test(c.name.trim())) ? "Column names use letters, digits and _" : null,
    dupes.size ? `Duplicate column ${[...dupes][0]}` : null,
  ].filter(Boolean) as string[];

  const sql = useMemo(() => {
    const n = quoteIdent(tname || "new_table");
    let s = `CREATE TABLE ${n} (\n${named.map(columnSql).join(",\n")}\n);`;
    if (rls) s += `\nALTER TABLE ${n} ENABLE ROW LEVEL SECURITY;`;
    if (grant) s += `\nGRANT SELECT, INSERT, UPDATE, DELETE ON ${n} TO authenticated;`;
    if (rls && ownerPolicy && hasOwner)
      s += `\nCREATE POLICY own_rows ON ${n} FOR ALL TO authenticated\n  USING (owner = current_user) WITH CHECK (owner = current_user);`;
    return s;
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [tname, cols, rls, grant, ownerPolicy, hasOwner]);

  const update = (key: number, patch: Partial<ColDraft>) => setCols((cs) => cs.map((c) => (c.key === key ? { ...c, ...patch } : c)));
  const setPk = (key: number, v: boolean) => setCols((cs) => cs.map((x) => ({ ...x, pk: x.key === key ? v : v ? false : x.pk })));
  function add(p: Partial<ColDraft> = {}) {
    const d = draft(p);
    setCols((cs) => {
      const next = p.pk ? cs.map((c) => ({ ...c, pk: false })) : cs;
      const existing = p.name ? next.findIndex((c) => c.name.trim() === p.name) : -1;
      if (existing >= 0) return next.map((c, i) => (i === existing ? { ...d, key: c.key } : c));
      return [...next, d];
    });
    if (!p.name) setFocusKey(d.key);
  }

  async function create() {
    setBusy(true);
    try {
      await runSql(sql, { silent: false });
      toast.success(`Created table ${tname}`);
      await qc.invalidateQueries({ queryKey: ["schema"] });
      onOpenChange(false);
      onCreated(tname);
    } catch (e) {
      toast.error("Could not create table", (e as Error).message);
    } finally {
      setBusy(false);
    }
  }

  return (
    <Drawer
      open={open}
      onOpenChange={onOpenChange}
      width={600}
      icon={<Table2 size={17} />}
      title="New table"
      description="Design the columns and access rules. The SQL is generated for you."
      footer={
        <>
          <span className="faint grow" style={{ fontSize: 12 }}>
            {problems[0] ?? `${named.length} column${named.length === 1 ? "" : "s"}`}
          </span>
          <button className="btn" onClick={() => onOpenChange(false)}>
            Cancel
          </button>
          <button className="btn primary" onClick={create} disabled={busy || problems.length > 0}>
            {busy ? "Creating…" : "Create table"}
          </button>
        </>
      }
    >
      <div className="drawer-section">
        <div className="field" style={{ marginBottom: 0 }}>
          <label htmlFor="tname">Table name</label>
          <input
            id="tname"
            className="input mono"
            placeholder="e.g. projects"
            value={name}
            onChange={(e) => setName(e.target.value)}
            onKeyDown={(e) => e.key === "Enter" && (e.metaKey || e.ctrlKey) && !problems.length && create()}
            autoFocus
          />
        </div>
      </div>

      <div className="drawer-section">
        <div className="drawer-section-title">
          Columns <span className="badge">{named.length}</span>
        </div>
        <div className="col-list">
          {cols.map((c) => (
            <ColumnCard
              key={c.key}
              c={c}
              autoFocus={c.key === focusKey}
              onChange={(p) => update(c.key, p)}
              onPk={(v) => setPk(c.key, v)}
              onRemove={() => setCols((cs) => cs.filter((x) => x.key !== c.key))}
            />
          ))}
        </div>
        <div className="preset-row">
          <button className="btn sm" onClick={() => add()}>
            <Plus size={13} /> Add column
          </button>
          {PRESETS.map((p) => (
            <Tip key={p.label} content={p.hint}>
              <button className="btn sm ghost mono" onClick={() => add(p.col)}>
                + {p.label}
              </button>
            </Tip>
          ))}
        </div>
      </div>

      <div className="drawer-section">
        <div className="drawer-section-title">Access</div>
        <div className="option-row">
          <Switch checked={rls} onChange={setRls} label="Enable row level security" />
          <div className="grow">
            <div className="title">Row level security</div>
            <div className="hint">Recommended. Non-superusers see no rows until a policy allows it.</div>
          </div>
        </div>
        <div className="option-row">
          <Switch checked={grant} onChange={setGrant} label="Grant to signed-in users" />
          <div className="grow">
            <div className="title">Allow signed-in users</div>
            <div className="hint">
              Grants SELECT, INSERT, UPDATE and DELETE to the <code>authenticated</code> role.
            </div>
          </div>
        </div>
        <div className="option-row" style={{ opacity: rls && hasOwner ? 1 : 0.55 }}>
          <Switch checked={ownerPolicy && rls && hasOwner} onChange={setOwnerPolicy} label="Users only see their own rows" disabled={!rls || !hasOwner} />
          <div className="grow">
            <div className="title">Users only see their own rows</div>
            <div className="hint">{hasOwner ? "Adds a policy matching the owner column to the current user." : "Add an owner column to use this."}</div>
          </div>
        </div>
      </div>

      <details className="sql-preview">
        <summary>Preview SQL</summary>
        <pre className="code">{sql}</pre>
      </details>
    </Drawer>
  );
}

function AddColumnDialog({ table, open, onOpenChange, onDone }: { table: TableInfo; open: boolean; onOpenChange: (o: boolean) => void; onDone: () => void }) {
  const toast = useToast();
  const qc = useQueryClient();
  const [c, setC] = useState<ColDraft>(draft({}));
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    if (open) setC(draft({}));
  }, [open]);
  const sql = `ALTER TABLE ${quoteIdent(table.name)} ADD COLUMN${columnSql(c).replace(/^ {2}/, " ")}`;
  const valid = IDENT.test(c.name.trim()) && !table.columns.some((x) => x.name === c.name.trim());
  async function submit() {
    setBusy(true);
    try {
      await runSql(sql, { silent: false });
      toast.success(`Added column ${c.name}`);
      await qc.invalidateQueries({ queryKey: ["schema"] });
      onOpenChange(false);
      onDone();
    } catch (e) {
      toast.error("Could not add column", (e as Error).message);
    } finally {
      setBusy(false);
    }
  }
  return (
    <Drawer
      open={open}
      onOpenChange={onOpenChange}
      width={480}
      icon={<Columns3 size={17} />}
      title="Add column"
      description={
        <>
          to <span className="mono">{table.name}</span>
        </>
      }
      footer={
        <>
          <button className="btn" onClick={() => onOpenChange(false)}>
            Cancel
          </button>
          <button className="btn primary" disabled={!valid || busy} onClick={submit}>
            {busy ? "Adding…" : "Add column"}
          </button>
        </>
      }
    >
      <div className="field">
        <label>Name</label>
        <input className="input mono" value={c.name} onChange={(e) => setC({ ...c, name: e.target.value })} onKeyDown={(e) => e.key === "Enter" && valid && submit()} autoFocus />
      </div>
      <div className="field">
        <label>Type</label>
        <select className="select mono" value={c.type} onChange={(e) => setC({ ...c, type: e.target.value })}>
          {SQL_TYPES.filter((t) => !t.endsWith("SERIAL")).map((t) => (
            <option key={t}>{t}</option>
          ))}
        </select>
      </div>
      <div className="field">
        <label>Default</label>
        <input className="input mono" placeholder="none" value={c.default} onChange={(e) => setC({ ...c, default: e.target.value })} />
        <div className="hint">A literal like 'draft' or 0, or an expression like now().</div>
      </div>
      <div className="col-opts" style={{ marginBottom: 18 }}>
        <ChipToggle on={!c.nullable} onChange={(v) => setC({ ...c, nullable: !v })}>
          Not null
        </ChipToggle>
        <ChipToggle on={c.unique} onChange={(v) => setC({ ...c, unique: v })}>
          Unique
        </ChipToggle>
      </div>
      <details className="sql-preview" open>
        <summary>SQL</summary>
        <pre className="code">{sql}</pre>
      </details>
    </Drawer>
  );
}

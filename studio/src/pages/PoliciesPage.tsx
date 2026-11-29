import { useEffect, useState } from "react";
import { useTab, useTabStatus } from "../workspace/workspace";
import { useQueryClient } from "@tanstack/react-query";
import { AlertTriangle, Eye, Pencil, Plus, ShieldCheck, Trash2 } from "lucide-react";
import { Drawer } from "../components/Dialog";
import { ConfirmDialog } from "../components/Confirm";
import { DataGrid } from "../components/DataGrid";
import { useToast } from "../components/Toast";
import { CommandBadge, Empty, Spinner, Switch } from "../components/ui";
import { SqlEditor } from "../components/SqlEditor";
import { runSql, type PolicyInfo, type SqlResponse, type TableInfo } from "../lib/api";
import { useSchema } from "../lib/hooks";
import { quoteIdent } from "../lib/sql";

const COMMANDS = ["ALL", "SELECT", "INSERT", "UPDATE", "DELETE"] as const;

export default function PoliciesTab() {
  const { tab } = useTab();
  const schema = useSchema();
  const table = schema.data?.tables.find((t) => t.name === tab.ref) ?? null;
  if (!table) {
    return schema.isLoading ? null : (
      <Empty icon={ShieldCheck} title={`Table "${tab.ref}" not found`}>
        It may have been dropped or renamed.
      </Empty>
    );
  }
  return (
    <div className="page">
      <TablePolicies key={table.name} table={table} />
    </div>
  );
}

function TablePolicies({ table }: { table: TableInfo }) {
  const qc = useQueryClient();
  const toast = useToast();
  const [editing, setEditing] = useState<PolicyInfo | "new" | null>(null);
  const [drop, setDrop] = useState<PolicyInfo | null>(null);
  const refresh = () => qc.invalidateQueries({ queryKey: ["schema"] });
  useTabStatus(`${table.name} · RLS ${table.rls_enabled ? "on" : "off"} · ${table.policies.length} ${table.policies.length === 1 ? "policy" : "policies"}`);

  async function toggleRls(on: boolean) {
    try {
      await runSql(`ALTER TABLE ${quoteIdent(table.name)} ${on ? "ENABLE" : "DISABLE"} ROW LEVEL SECURITY`, { silent: false });
      toast.success(on ? "Row level security enabled" : "Row level security disabled");
      refresh();
    } catch (e) {
      toast.error("Failed", (e as Error).message);
    }
  }

  return (
    <div className="page-pad" style={{ maxWidth: 960 }}>
      <div className="row" style={{ marginBottom: 16, alignItems: "flex-start" }}>
        <div className="grow">
          <div className="eyebrow">Row level security</div>
          <h2 className="mono" style={{ fontSize: 20 }}>
            {table.name}
          </h2>
          <div className="faint" style={{ fontSize: 12, marginTop: 2 }}>
            {table.policies.length} {table.policies.length === 1 ? "policy" : "policies"} · grants: {Object.keys(table.grants).join(", ") || "none"}
          </div>
        </div>
        <label className="row" style={{ fontWeight: 500 }}>
          Row level security
          <Switch checked={table.rls_enabled} onChange={toggleRls} label="Row level security" />
        </label>
      </div>

      {!table.rls_enabled ? (
        <div className="callout warn" style={{ marginBottom: 16 }}>
          <AlertTriangle size={15} color="var(--yellow)" />
          <div>
            <strong style={{ color: "var(--text)" }}>RLS is disabled.</strong> Every role with SELECT on this table can read every row. Enable it to control access per row.
          </div>
        </div>
      ) : table.policies.length === 0 ? (
        <div className="callout accent" style={{ marginBottom: 16 }}>
          <ShieldCheck size={15} color="var(--accent)" />
          <div>RLS is on but there are no policies, so only superusers can see or change rows. Add a policy to grant access.</div>
        </div>
      ) : null}

      <div className="row" style={{ marginBottom: 10 }}>
        <h3 className="grow" style={{ fontSize: 13 }}>
          Policies
        </h3>
        <button className="btn sm primary" onClick={() => setEditing("new")}>
          <Plus size={13} /> New policy
        </button>
      </div>

      {table.policies.map((p) => (
        <div key={p.name} className="policy-card">
          <div className="head">
            <strong>{p.name}</strong>
            <CommandBadge cmd={p.command} />
            <span className="faint" style={{ fontSize: 12 }}>
              to
            </span>
            {p.roles.map((r) => (
              <span key={r} className="badge mono">
                {r}
              </span>
            ))}
            <span className="grow" />
            <button className="btn ghost sm icon" onClick={() => setEditing(p)} aria-label={`Edit ${p.name}`}>
              <Pencil size={13} />
            </button>
            <button className="btn ghost sm icon" onClick={() => setDrop(p)} aria-label={`Delete ${p.name}`}>
              <Trash2 size={13} />
            </button>
          </div>
          <div className="body">
            {p.using && (
              <div>
                <div className="expr-label">USING — which existing rows are visible / affected</div>
                <pre className="code">{p.using}</pre>
              </div>
            )}
            {p.check && (
              <div>
                <div className="expr-label">WITH CHECK — which new rows are allowed</div>
                <pre className="code">{p.check}</pre>
              </div>
            )}
          </div>
        </div>
      ))}

      <TestAsRole table={table} />

      <PolicyDialog table={table} policy={editing} onClose={() => setEditing(null)} onSaved={refresh} />
      <ConfirmDialog
        open={!!drop}
        onOpenChange={(o) => !o && setDrop(null)}
        title={`Delete policy "${drop?.name}"?`}
        danger
        confirmLabel="Delete policy"
        onConfirm={async () => {
          try {
            await runSql(`DROP POLICY ${quoteIdent(drop!.name)} ON ${quoteIdent(table.name)}`, { silent: false });
            toast.success("Policy deleted");
            refresh();
          } catch (e) {
            toast.error("Failed", (e as Error).message);
          }
        }}
      />
    </div>
  );
}

const TEMPLATES: { label: string; command: (typeof COMMANDS)[number]; using?: string; check?: string; roles: string[] }[] = [
  { label: "Users manage their own rows", command: "ALL", using: "owner_id = current_user_id()", check: "owner_id = current_user_id()", roles: ["authenticated"] },
  { label: "Everyone can read", command: "SELECT", using: "true", roles: ["public"] },
  { label: "Signed-in users can read", command: "SELECT", using: "true", roles: ["authenticated"] },
  { label: "Users insert rows they own", command: "INSERT", check: "owner_id = current_user_id()", roles: ["authenticated"] },
  { label: "Team members via lookup", command: "SELECT", using: "EXISTS (SELECT 1 FROM memberships m WHERE m.team_id = team_id AND m.user_id = current_user_id())", roles: ["authenticated"] },
];

function PolicyDialog({ table, policy, onClose, onSaved }: { table: TableInfo; policy: PolicyInfo | "new" | null; onClose: () => void; onSaved: () => void }) {
  const schema = useSchema();
  const toast = useToast();
  const [name, setName] = useState("");
  const [command, setCommand] = useState<(typeof COMMANDS)[number]>("SELECT");
  const [roles, setRoles] = useState<string[]>(["authenticated"]);
  const [using, setUsing] = useState("");
  const [check, setCheck] = useState("");
  const [busy, setBusy] = useState(false);
  const isNew = policy === "new";

  useEffect(() => {
    if (!policy) return;
    if (policy === "new") {
      setName("");
      setCommand("SELECT");
      setRoles(["authenticated"]);
      setUsing("");
      setCheck("");
    } else {
      setName(policy.name);
      setCommand(policy.command);
      setRoles(policy.roles);
      setUsing(policy.using ?? "");
      setCheck(policy.check ?? "");
    }
  }, [policy]);

  const showUsing = command !== "INSERT";
  const showCheck = command === "ALL" || command === "INSERT" || command === "UPDATE";
  const sql = `CREATE OR REPLACE POLICY ${quoteIdent(name || "policy_name")} ON ${quoteIdent(table.name)}\n  FOR ${command} TO ${roles.length ? roles.map((r) => (r === "public" ? "public" : quoteIdent(r))).join(", ") : "public"}${
    showUsing && using.trim() ? `\n  USING (${using.trim()})` : ""
  }${showCheck && check.trim() ? `\n  WITH CHECK (${check.trim()})` : ""}`;
  const allRoles = ["public", ...(schema.data?.roles ?? []).filter((r) => !r.superuser).map((r) => r.name)];

  return (
    <Drawer
      open={!!policy}
      onOpenChange={(o) => !o && onClose()}
      width={620}
      icon={<ShieldCheck size={17} />}
      title={isNew ? "New policy" : `Edit policy "${name}"`}
      description={<>on <span className="mono">{table.name}</span></>}
      footer={
        <>
          <button className="btn" onClick={onClose}>
            Cancel
          </button>
          <button
            className="btn primary"
            disabled={busy || !name.trim() || (!using.trim() && !check.trim())}
            onClick={async () => {
              setBusy(true);
              try {
                const stmts = [];
                if (!isNew && policy && policy.name !== name) stmts.push(`DROP POLICY ${quoteIdent(policy.name)} ON ${quoteIdent(table.name)}`);
                stmts.push(sql);
                await runSql(stmts.join(";\n"), { silent: false });
                toast.success("Policy saved");
                onSaved();
                onClose();
              } catch (e) {
                toast.error("Could not save policy", (e as Error).message);
              } finally {
                setBusy(false);
              }
            }}
          >
            {busy ? "Saving…" : "Save policy"}
          </button>
        </>
      }
    >
      {isNew && (
        <div className="field">
          <label>Start from a template</label>
          <div className="row wrap">
            {TEMPLATES.map((t) => (
              <button
                key={t.label}
                className="btn sm"
                onClick={() => {
                  setCommand(t.command);
                  setUsing(t.using ?? "");
                  setCheck(t.check ?? "");
                  setRoles(t.roles);
                  if (!name) setName(t.label.toLowerCase().replace(/[^a-z]+/g, "_").replace(/^_|_$/g, "").slice(0, 40));
                }}
              >
                {t.label}
              </button>
            ))}
          </div>
        </div>
      )}
      <div className="row" style={{ alignItems: "flex-start" }}>
        <div className="field grow">
          <label>Name</label>
          <input className="input" value={name} onChange={(e) => setName(e.target.value)} />
        </div>
        <div className="field" style={{ width: 160 }}>
          <label>Command</label>
          <select className="select" value={command} onChange={(e) => setCommand(e.target.value as (typeof COMMANDS)[number])}>
            {COMMANDS.map((c) => (
              <option key={c}>{c}</option>
            ))}
          </select>
        </div>
      </div>
      <div className="field">
        <label>Applies to roles</label>
        <div className="row wrap">
          {allRoles.map((r) => (
            <label key={r} className="badge" style={{ cursor: "pointer", height: 26 }}>
              <input type="checkbox" className="checkbox" checked={roles.includes(r)} onChange={(e) => setRoles(e.target.checked ? [...roles, r] : roles.filter((x) => x !== r))} />
              <span className="mono">{r}</span>
            </label>
          ))}
        </div>
      </div>
      {showUsing && (
        <div className="field">
          <label>USING expression</label>
          <div style={{ border: "1px solid var(--border-strong)", borderRadius: 6, overflow: "hidden", height: 80, display: "flex" }}>
            <SqlEditor value={using} onChange={setUsing} schema={schema.data} minimal placeholder="owner_id = current_user_id()" />
          </div>
          <span className="hint">Rows for which this is true can be {command === "DELETE" ? "deleted" : command === "UPDATE" ? "updated" : "seen"}.</span>
        </div>
      )}
      {showCheck && (
        <div className="field">
          <label>WITH CHECK expression</label>
          <div style={{ border: "1px solid var(--border-strong)", borderRadius: 6, overflow: "hidden", height: 80, display: "flex" }}>
            <SqlEditor value={check} onChange={setCheck} schema={schema.data} minimal placeholder="owner_id = current_user_id()" />
          </div>
          <span className="hint">New or updated rows must satisfy this. If empty, USING is used.</span>
        </div>
      )}
      <pre className="code">{sql}</pre>
    </Drawer>
  );
}

function TestAsRole({ table }: { table: TableInfo }) {
  const schema = useSchema();
  const roles = (schema.data?.roles ?? []).filter((r) => !r.superuser);
  const [role, setRole] = useState(roles.find((r) => r.login)?.name ?? "anon");
  const [res, setRes] = useState<SqlResponse | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const result = res?.results.find((r) => r.kind === "rows");
  return (
    <div className="card" style={{ marginTop: 24 }}>
      <div className="card-head" style={{ flexWrap: "wrap" }}>
        <Eye size={14} />
        <h3>Test as role</h3>
        <span className="grow" />
        <select className="select" style={{ width: 180 }} value={role} onChange={(e) => setRole(e.target.value)} aria-label="Role">
          {roles.map((r) => (
            <option key={r.name} value={r.name}>
              {r.name}
            </option>
          ))}
        </select>
        <button
          className="btn sm"
          disabled={busy}
          onClick={async () => {
            setBusy(true);
            setErr(null);
            try {
              const r = await runSql(`SELECT * FROM ${quoteIdent(table.name)} LIMIT 100`, { asRole: role });
              setRes(r);
            } catch (e) {
              setRes(null);
              setErr((e as Error).message);
            } finally {
              setBusy(false);
            }
          }}
        >
          {busy ? <Spinner /> : <Eye size={13} />} Preview rows
        </button>
      </div>
      {err && (
        <div style={{ padding: 12 }}>
          <div className="callout danger">{err}</div>
        </div>
      )}
      {!err && !result && <div className="faint" style={{ padding: 16 }}>See exactly which rows a role can read with the current grants and policies.</div>}
      {result && result.kind === "rows" && (
        <>
          <div className="faint" style={{ padding: "8px 16px", fontSize: 12 }}>
            <strong style={{ color: "var(--text)" }}>{role}</strong> can see {result.row_count} of {table.row_count} rows
          </div>
          {result.rows.length > 0 && (
            <div style={{ height: Math.min(320, 36 + result.rows.length * 32), display: "flex", borderTop: "1px solid var(--border)" }}>
              <DataGrid columns={result.columns.map((c) => ({ name: c.name, type: c.type }))} rows={result.rows} />
            </div>
          )}
        </>
      )}
    </div>
  );
}

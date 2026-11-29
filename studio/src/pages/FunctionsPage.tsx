import { useEffect, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { FunctionSquare, Play, Save, Trash2 } from "lucide-react";
import { SqlEditor } from "../components/SqlEditor";
import { ConfirmDialog } from "../components/Confirm";
import { useToast } from "../components/Toast";
import { Empty, Spinner } from "../components/ui";
import { runSql, type FunctionInfo } from "../lib/api";
import { useSchema } from "../lib/hooks";
import { quoteIdent, toSqlLiteral } from "../lib/sql";
import { cellText, relativeTime } from "../lib/format";
import { useAuth } from "../auth/AuthContext";
import { useTab, useTabStatus, useWorkspace } from "../workspace/workspace";

const NEW_FN = `CREATE OR REPLACE FUNCTION full_name(first TEXT, last TEXT) RETURNS TEXT
IMMUTABLE
AS $$
  SELECT trim(first || ' ' || last)
$$;`;

function definition(f: FunctionInfo) {
  const params = f.params.map((p) => `${p.name} ${p.type.toUpperCase()}`).join(", ");
  const opts = [f.volatility.toUpperCase(), f.security_definer ? "SECURITY DEFINER" : null].filter(Boolean).join(" ");
  return `CREATE OR REPLACE FUNCTION ${quoteIdent(f.name)}(${params}) RETURNS ${f.returns.toUpperCase()}\n${opts}\nAS $$\n  ${f.body.replace(/\n/g, "\n  ")}\n$$;`;
}

export default function FunctionTab() {
  const { tab } = useTab();
  const ws = useWorkspace();
  const schema = useSchema();
  const qc = useQueryClient();
  const toast = useToast();
  const { user } = useAuth();
  const fn = tab.ref ? (schema.data?.functions.find((f) => f.name === tab.ref) ?? null) : null;
  const [code, setCode] = useState(tab.ref ? "" : NEW_FN);
  const [busy, setBusy] = useState(false);
  const [drop, setDrop] = useState(false);
  const [args, setArgs] = useState<Record<string, string>>({});
  const [result, setResult] = useState<{ ok: boolean; text: string } | null>(null);
  useTabStatus(fn ? `${fn.name}(${fn.params.length} args) → ${fn.returns} · ${fn.volatility}` : tab.ref ? null : "Unsaved function");

  useEffect(() => {
    if (fn) setCode(definition(fn));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [fn?.body, fn?.name, fn?.volatility, fn?.security_definer]);

  if (tab.ref && schema.data && !fn) {
    return <Empty icon={FunctionSquare} title={`Function ${tab.ref}() not found`}>It may have been dropped.</Empty>;
  }

  async function save() {
    setBusy(true);
    try {
      await runSql(code, { silent: false });
      toast.success("Function saved");
      await qc.invalidateQueries({ queryKey: ["schema"] });
      const m = code.match(/FUNCTION\s+("?)([A-Za-z_][\w]*)\1/i);
      const name = m ? (m[1] ? m[2] : m[2].toLowerCase()) : null;
      if (name && name !== tab.ref) {
        ws.open({ kind: "function", ref: name });
        if (!tab.ref) ws.close(tab.id);
      }
    } catch (e) {
      toast.error("Could not save function", (e as Error).message);
    } finally {
      setBusy(false);
    }
  }

  async function test() {
    if (!fn) return;
    const call = `SELECT ${quoteIdent(fn.name)}(${fn.params.map((p) => (args[p.name] === undefined || args[p.name] === "" ? "NULL" : toSqlLiteral(args[p.name], p.type))).join(", ")}) AS result`;
    try {
      const r = await runSql(call);
      const res = r.results[0];
      setResult({ ok: true, text: res.kind === "rows" ? cellText(res.rows[0]?.[0]) : "" });
    } catch (e) {
      setResult({ ok: false, text: (e as Error).message });
    }
  }

  return (
    <>
      <div className="toolbar">
        <span className="vt-title">
          <FunctionSquare size={15} color="var(--orange)" />
          <strong className="mono">{fn ? `${fn.name}(${fn.params.map((p) => `${p.name} ${p.type}`).join(", ")}) → ${fn.returns}` : "New function"}</strong>
        </span>
        {fn && <span className="badge">{fn.volatility}</span>}
        {fn?.security_definer && <span className="badge violet">security definer</span>}
        <span className="grow" />
        {fn && (
          <span className="faint desktop-only" style={{ fontSize: 12 }}>
            by {fn.owner} · {relativeTime(fn.created_at)}
          </span>
        )}
        {user?.superuser && (
          <>
            {fn && (
              <button className="btn sm danger" onClick={() => setDrop(true)}>
                <Trash2 size={13} /> Drop
              </button>
            )}
            <button className="btn sm primary" onClick={save} disabled={busy}>
              {busy ? <Spinner /> : <Save size={13} />} Save
            </button>
          </>
        )}
      </div>
      <div style={{ height: 300, display: "flex", flex: "none", borderBottom: "1px solid var(--border)" }}>
        <SqlEditor value={code} onChange={setCode} schema={schema.data} onRun={save} onSave={save} />
      </div>
      <div className="page">
        <div className="page-pad" style={{ maxWidth: 760, margin: 0 }}>
          {fn ? (
            <>
              <div className="eyebrow">Try it</div>
              <div className="fn-try">
                {fn.params.map((p) => (
                  <div className="field" key={p.name}>
                    <label className="mono">
                      {p.name} <span className="faint">{p.type}</span>
                    </label>
                    <input className="input mono" placeholder="NULL" value={args[p.name] ?? ""} onChange={(e) => setArgs({ ...args, [p.name]: e.target.value })} onKeyDown={(e) => e.key === "Enter" && test()} />
                  </div>
                ))}
                <button className="btn" onClick={test}>
                  <Play size={13} /> Run {fn.name}()
                </button>
              </div>
              {result && (
                <pre className="code" style={{ marginTop: 14, color: result.ok ? undefined : "var(--red)" }}>
                  {result.text}
                </pre>
              )}
            </>
          ) : (
            <p className="muted" style={{ margin: 0 }}>
              Write the function above and press <span className="inline-code">⌘S</span> or Save. SQL functions can be used in queries and in row level security policies.
            </p>
          )}
        </div>
      </div>
      <ConfirmDialog
        open={drop}
        onOpenChange={setDrop}
        title={`Drop function ${fn?.name}()?`}
        danger
        confirmLabel="Drop function"
        onConfirm={async () => {
          try {
            await runSql(`DROP FUNCTION ${quoteIdent(fn!.name)}`, { silent: false });
            toast.success("Function dropped");
            ws.close(tab.id);
            qc.invalidateQueries({ queryKey: ["schema"] });
          } catch (e) {
            toast.error("Failed", (e as Error).message);
          }
        }}
      >
        <p className="muted" style={{ margin: 0 }}>Policies and queries that call this function will fail until it's recreated.</p>
      </ConfirmDialog>
    </>
  );
}

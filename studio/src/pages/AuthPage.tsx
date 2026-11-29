import { useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import * as DM from "@radix-ui/react-dropdown-menu";
import { Check, Copy, KeyRound, MoreHorizontal, Plus, Shield, Trash2, UserRound, Users } from "lucide-react";
import { TopBar } from "../components/Shell";
import { Dialog, Drawer } from "../components/Dialog";
import { ConfirmDialog } from "../components/Confirm";
import { useToast } from "../components/Toast";
import { Empty, Switch } from "../components/ui";
import { api, runSql, serverUrl, type RoleInfo } from "../lib/api";
import { relativeTime } from "../lib/format";
import { useSchema } from "../lib/hooks";
import { quoteIdent, quoteLiteral } from "../lib/sql";
import { useAuth } from "../auth/AuthContext";
import { useTabStatus } from "../workspace/workspace";

type Tab = "users" | "permissions";
const PRIVS = ["SELECT", "INSERT", "UPDATE", "DELETE"] as const;

export default function RolesView() {
  const [tab, setTab] = useState<Tab>("users");
  const schema = useSchema();
  useTabStatus(schema.data ? `${schema.data.roles.filter((r) => r.login).length} users · ${schema.data.roles.filter((r) => !r.login).length} roles` : null);
  return (
    <>
      <TopBar title="Users & Roles" crumb="Security">
        <div className="tabs" role="tablist">
          <button role="tab" aria-selected={tab === "users"} onClick={() => setTab("users")}>
            <Users size={13} /> Users & roles
          </button>
          <button role="tab" aria-selected={tab === "permissions"} onClick={() => setTab("permissions")}>
            <Shield size={13} /> Table permissions
          </button>
        </div>
      </TopBar>
      <div className="page">
        <div className="page-pad">
          {tab === "users" && <UsersTab />}
          {tab === "permissions" && <PermissionsTab />}
        </div>
      </div>
    </>
  );
}

function UsersTab() {
  const schema = useSchema();
  const { user } = useAuth();
  const qc = useQueryClient();
  const toast = useToast();
  const [create, setCreate] = useState<null | "user" | "role">(null);
  const [password, setPassword] = useState<RoleInfo | null>(null);
  const [drop, setDrop] = useState<RoleInfo | null>(null);
  const roles = schema.data?.roles ?? [];
  const exec = async (sql: string, ok: string) => {
    try {
      await runSql(sql, { silent: false });
      toast.success(ok);
      qc.invalidateQueries({ queryKey: ["schema"] });
    } catch (e) {
      toast.error("Failed", (e as Error).message);
    }
  };

  return (
    <>
      <div className="row" style={{ marginBottom: 14 }}>
        <p className="muted grow" style={{ margin: 0 }}>
          Users sign in and get the <span className="inline-code">authenticated</span> role. Roles group permissions and can be targeted by policies.
        </p>
        <button className="btn" onClick={() => setCreate("role")}>
          <Plus size={14} /> Role
        </button>
        <button className="btn primary" onClick={() => setCreate("user")}>
          <Plus size={14} /> User
        </button>
      </div>
      <div className="card table-scroll">
        <table className="table">
          <thead>
            <tr>
              <th>Name</th>
              <th>Type</th>
              <th>Attributes</th>
              <th>Member of</th>
              <th>Created</th>
              <th style={{ width: 40 }} />
            </tr>
          </thead>
          <tbody>
            {roles.map((r) => (
              <tr key={r.name}>
                <td>
                  <div className="row">
                    {r.login ? <UserRound size={14} className="faint" /> : <Users size={14} className="faint" />}
                    <span className="mono">{r.name}</span>
                    {r.name === user?.user && <span className="badge">you</span>}
                  </div>
                </td>
                <td className="muted">{r.login ? "User" : "Role"}</td>
                <td>
                  <div className="row wrap" style={{ gap: 4 }}>
                    {r.superuser && <span className="badge accent">superuser</span>}
                    {r.bypass_rls && !r.superuser && <span className="badge violet">bypass RLS</span>}
                    {r.builtin && <span className="badge">built-in</span>}
                  </div>
                </td>
                <td className="mono muted" style={{ fontSize: 12 }}>
                  {r.member_of.join(", ") || "–"}
                </td>
                <td className="faint">{relativeTime(r.created_at)}</td>
                <td>
                  <DM.Root>
                    <DM.Trigger asChild>
                      <button className="btn ghost sm icon" aria-label={`Actions for ${r.name}`}>
                        <MoreHorizontal size={14} />
                      </button>
                    </DM.Trigger>
                    <DM.Portal>
                      <DM.Content className="menu" align="end">
                        {r.login && (
                          <DM.Item className="menu-item" onSelect={() => setPassword(r)}>
                            <KeyRound size={14} /> Set password
                          </DM.Item>
                        )}
                        {!r.builtin && (
                          <DM.Item className="menu-item" onSelect={() => exec(`ALTER ROLE ${quoteIdent(r.name)} WITH ${r.superuser ? "NOSUPERUSER" : "SUPERUSER"}`, r.superuser ? "Superuser removed" : "Made superuser")}>
                            <Shield size={14} /> {r.superuser ? "Remove superuser" : "Make superuser"}
                          </DM.Item>
                        )}
                        {!r.builtin && r.name !== user?.user && (
                          <>
                            <DM.Separator className="menu-sep" />
                            <DM.Item className="menu-item danger" onSelect={() => setDrop(r)}>
                              <Trash2 size={14} /> Delete
                            </DM.Item>
                          </>
                        )}
                      </DM.Content>
                    </DM.Portal>
                  </DM.Root>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      <CreateRoleDialog kind={create} roles={roles} onClose={() => setCreate(null)} />
      <PasswordDialog role={password} onClose={() => setPassword(null)} />
      <ConfirmDialog
        open={!!drop}
        onOpenChange={(o) => !o && setDrop(null)}
        title={`Delete ${drop?.login ? "user" : "role"} ${drop?.name}?`}
        danger
        confirmLabel="Delete"
        onConfirm={() => exec(`DROP ROLE ${quoteIdent(drop!.name)}`, `Deleted ${drop!.name}`)}
      >
        <p className="muted" style={{ margin: 0 }}>
          Grants and policy assignments for this {drop?.login ? "user" : "role"} are removed too.
        </p>
      </ConfirmDialog>
    </>
  );
}

function CreateRoleDialog({ kind, roles, onClose }: { kind: null | "user" | "role"; roles: RoleInfo[]; onClose: () => void }) {
  const toast = useToast();
  const qc = useQueryClient();
  const [name, setName] = useState("");
  const [password, setPassword] = useState("");
  const [superuser, setSuperuser] = useState(false);
  const [bypass, setBypass] = useState(false);
  const [member, setMember] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);
  const groups = roles.filter((r) => !r.login && !["anon", "authenticated", "service_role"].includes(r.name));
  const reset = () => {
    setName("");
    setPassword("");
    setSuperuser(false);
    setBypass(false);
    setMember([]);
  };
  const isUser = kind === "user";
  const sql = `CREATE ${isUser ? "USER" : "ROLE"} ${quoteIdent(name || "name")}${isUser ? ` WITH PASSWORD ${quoteLiteral(password ? "••••••••" : "")}` : ""}${superuser ? " SUPERUSER" : ""}${bypass ? " BYPASSRLS" : ""}${member.length ? ` IN ROLE ${member.map(quoteIdent).join(", ")}` : ""}`;
  return (
    <Drawer
      width={480}
      icon={isUser ? <UserRound size={17} /> : <Users size={17} />}
      open={!!kind}
      onOpenChange={(o) => {
        if (!o) {
          onClose();
          reset();
        }
      }}
      title={isUser ? "New user" : "New role"}
      description={isUser ? "Users can sign in to the Studio, the CLI and the API." : "Roles can't sign in; use them to group privileges."}
      footer={
        <>
          <button className="btn" onClick={onClose}>
            Cancel
          </button>
          <button
            className="btn primary"
            disabled={busy || !name.trim() || (isUser && password.length < 8)}
            onClick={async () => {
              setBusy(true);
              try {
                const real = `CREATE ${isUser ? "USER" : "ROLE"} ${quoteIdent(name.trim())}${isUser ? ` WITH PASSWORD ${quoteLiteral(password)}` : ""}${superuser ? " SUPERUSER" : ""}${bypass ? " BYPASSRLS" : ""}${member.length ? ` IN ROLE ${member.map(quoteIdent).join(", ")}` : ""}`;
                await runSql(real);
                toast.success(`${isUser ? "User" : "Role"} ${name} created`);
                qc.invalidateQueries({ queryKey: ["schema"] });
                onClose();
                reset();
              } catch (e) {
                toast.error("Could not create", (e as Error).message);
              } finally {
                setBusy(false);
              }
            }}
          >
            Create
          </button>
        </>
      }
    >
      <div className="field">
        <label>Name</label>
        <input className="input mono" value={name} onChange={(e) => setName(e.target.value)} autoFocus autoCapitalize="none" />
      </div>
      {isUser && (
        <div className="field">
          <label>Password</label>
          <input className="input" type="password" value={password} onChange={(e) => setPassword(e.target.value)} autoComplete="new-password" />
          <span className="hint">At least 8 characters. Stored as an Argon2id hash.</span>
        </div>
      )}
      {groups.length > 0 && (
        <div className="field">
          <label>Member of</label>
          <div className="row wrap">
            {groups.map((g) => (
              <label key={g.name} className="badge" style={{ cursor: "pointer", height: 26 }}>
                <input type="checkbox" className="checkbox" checked={member.includes(g.name)} onChange={(e) => setMember(e.target.checked ? [...member, g.name] : member.filter((m) => m !== g.name))} />
                {g.name}
              </label>
            ))}
          </div>
        </div>
      )}
      <div className="stack" style={{ gap: 10, marginBottom: 14 }}>
        <label className="row">
          <Switch checked={superuser} onChange={setSuperuser} label="Superuser" /> Superuser <span className="hint">— full access, skips RLS</span>
        </label>
        <label className="row">
          <Switch checked={bypass} onChange={setBypass} label="Bypass RLS" /> Bypass row level security
        </label>
      </div>
      <pre className="code">{sql}</pre>
    </Drawer>
  );
}

function PasswordDialog({ role, onClose }: { role: RoleInfo | null; onClose: () => void }) {
  const [pw, setPw] = useState("");
  const toast = useToast();
  return (
    <Dialog
      open={!!role}
      onOpenChange={(o) => {
        if (!o) {
          onClose();
          setPw("");
        }
      }}
      title={`Set password for ${role?.name}`}
      footer={
        <>
          <button className="btn" onClick={onClose}>
            Cancel
          </button>
          <button
            className="btn primary"
            disabled={pw.length < 8}
            onClick={async () => {
              try {
                await runSql(`ALTER USER ${quoteIdent(role!.name)} WITH PASSWORD ${quoteLiteral(pw)}`);
                toast.success("Password updated");
                setPw("");
                onClose();
              } catch (e) {
                toast.error("Failed", (e as Error).message);
              }
            }}
          >
            Update password
          </button>
        </>
      }
    >
      <div className="field" style={{ marginBottom: 0 }}>
        <label>New password</label>
        <input className="input" type="password" value={pw} onChange={(e) => setPw(e.target.value)} autoFocus autoComplete="new-password" />
      </div>
    </Dialog>
  );
}

function PermissionsTab() {
  const schema = useSchema();
  const qc = useQueryClient();
  const toast = useToast();
  const roles = (schema.data?.roles ?? []).filter((r) => !r.superuser);
  const [role, setRole] = useState("authenticated");
  const tables = schema.data?.tables ?? [];
  const toggle = async (table: string, priv: string, on: boolean) => {
    const target = role === "public" ? "public" : quoteIdent(role);
    try {
      await runSql(on ? `GRANT ${priv} ON ${quoteIdent(table)} TO ${target}` : `REVOKE ${priv} ON ${quoteIdent(table)} FROM ${target}`);
      qc.invalidateQueries({ queryKey: ["schema"] });
    } catch (e) {
      toast.error("Failed", (e as Error).message);
    }
  };
  return (
    <>
      <div className="row wrap" style={{ marginBottom: 14 }}>
        <label className="label">Role</label>
        <select className="select" style={{ width: 220 }} value={role} onChange={(e) => setRole(e.target.value)}>
          <option value="public">public (everyone)</option>
          {roles.map((r) => (
            <option key={r.name} value={r.name}>
              {r.name}
            </option>
          ))}
        </select>
        <span className="hint grow">Privileges decide which statements a role may run. Row level security then decides which rows.</span>
      </div>
      {tables.length === 0 ? (
        <div className="card">
          <Empty icon={Shield} title="No tables">Create a table first.</Empty>
        </div>
      ) : (
        <div className="card table-scroll">
          <table className="table grant-matrix">
            <thead>
              <tr>
                <th>Table</th>
                {PRIVS.map((p) => (
                  <th key={p}>{p}</th>
                ))}
                <th>RLS</th>
              </tr>
            </thead>
            <tbody>
              {tables.map((t) => {
                const granted = t.grants[role] ?? [];
                return (
                  <tr key={t.name}>
                    <td className="mono">{t.name}</td>
                    {PRIVS.map((p) => (
                      <td key={p}>
                        <input type="checkbox" className="checkbox" checked={granted.includes(p)} onChange={(e) => toggle(t.name, p, e.target.checked)} aria-label={`${p} on ${t.name}`} />
                      </td>
                    ))}
                    <td>{t.rls_enabled ? <span className="badge green">on</span> : <span className="badge">off</span>}</td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      )}
    </>
  );
}

export function KeysTab() {
  const keys = useQuery({ queryKey: ["api-keys"], queryFn: api.apiKeys });
  const qc = useQueryClient();
  const toast = useToast();
  const [open, setOpen] = useState(false);
  const [name, setName] = useState("");
  const [kind, setKind] = useState<"anon" | "service">("anon");
  const [created, setCreated] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);
  const [del, setDel] = useState<string | null>(null);
  const base = serverUrl() || window.location.origin;
  return (
    <>
      <div className="row" style={{ marginBottom: 14 }}>
        <p className="muted grow" style={{ margin: 0 }}>
          API keys let apps call the REST API and realtime feed. <strong>anon</strong> keys run as the <span className="inline-code">anon</span> role (RLS applies); <strong>service</strong> keys have full access and must stay on your server.
        </p>
        <button className="btn primary" onClick={() => setOpen(true)}>
          <Plus size={14} /> New key
        </button>
      </div>
      <div className="card table-scroll">
        {keys.data?.items.length === 0 ? (
          <Empty icon={KeyRound} title="No API keys">Create a key to access the REST API from an app.</Empty>
        ) : (
          <table className="table">
            <thead>
              <tr>
                <th>Name</th>
                <th>Type</th>
                <th>Key</th>
                <th>Created</th>
                <th style={{ width: 40 }} />
              </tr>
            </thead>
            <tbody>
              {keys.data?.items.map((k) => (
                <tr key={k.id}>
                  <td>{k.name}</td>
                  <td>{k.kind === "service" ? <span className="badge red">service</span> : <span className="badge blue">anon</span>}</td>
                  <td className="mono faint">{k.prefix}…</td>
                  <td className="faint">{relativeTime(k.created_at)}</td>
                  <td>
                    <button className="btn ghost sm icon" onClick={() => setDel(k.id)} aria-label={`Revoke ${k.name}`}>
                      <Trash2 size={13} />
                    </button>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </div>
      <div className="section-title">Use the REST API</div>
      <pre className="code">{`curl "${base}/v1/rest/notes?select=id,body&order=id.desc&limit=10" \\
  -H "apikey: <your key>"

curl -X POST "${base}/v1/rest/notes" -H "apikey: <your key>" \\
  -H "content-type: application/json" -d '{"body": "hello"}'`}</pre>

      <Drawer
        width={480}
        icon={<KeyRound size={17} />}
        open={open}
        onOpenChange={(o) => {
          setOpen(o);
          if (!o) {
            setCreated(null);
            setName("");
            setCopied(false);
          }
        }}
        title={created ? "Copy your key" : "New API key"}
        description={created ? "This is the only time the full key is shown." : undefined}
        footer={
          created ? (
            <button className="btn primary" onClick={() => setOpen(false)}>
              Done
            </button>
          ) : (
            <>
              <button className="btn" onClick={() => setOpen(false)}>
                Cancel
              </button>
              <button
                className="btn primary"
                onClick={async () => {
                  try {
                    const r = await api.createApiKey(name, kind);
                    setCreated(r.key);
                    qc.invalidateQueries({ queryKey: ["api-keys"] });
                  } catch (e) {
                    toast.error("Failed", (e as Error).message);
                  }
                }}
              >
                Create key
              </button>
            </>
          )
        }
      >
        {created ? (
          <div className="row">
            <code className="code grow" style={{ wordBreak: "break-all" }}>
              {created}
            </code>
            <button
              className="btn icon"
              aria-label="Copy key"
              onClick={() => {
                navigator.clipboard?.writeText(created);
                setCopied(true);
              }}
            >
              {copied ? <Check size={14} color="var(--green)" /> : <Copy size={14} />}
            </button>
          </div>
        ) : (
          <>
            <div className="field">
              <label>Name</label>
              <input className="input" placeholder="e.g. Mobile app" value={name} onChange={(e) => setName(e.target.value)} autoFocus />
            </div>
            <div className="field" style={{ marginBottom: 0 }}>
              <label>Type</label>
              <div className="tabs" role="tablist">
                <button role="tab" aria-selected={kind === "anon"} onClick={() => setKind("anon")}>
                  anon — public, RLS applies
                </button>
                <button role="tab" aria-selected={kind === "service"} onClick={() => setKind("service")}>
                  service — full access
                </button>
              </div>
            </div>
          </>
        )}
      </Drawer>
      <ConfirmDialog
        open={!!del}
        onOpenChange={(o) => !o && setDel(null)}
        title="Revoke API key?"
        danger
        confirmLabel="Revoke"
        onConfirm={async () => {
          await api.deleteApiKey(del!);
          qc.invalidateQueries({ queryKey: ["api-keys"] });
          toast.success("Key revoked");
        }}
      >
        <p className="muted" style={{ margin: 0 }}>
          Apps using this key stop working immediately.
        </p>
      </ConfirmDialog>
    </>
  );
}

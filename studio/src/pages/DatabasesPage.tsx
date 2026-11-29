import { useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { ArrowRight, Copy, Database, Plus, Trash2 } from "lucide-react";
import { TopBar, useDialogs } from "../components/Shell";
import { ConfirmDialog } from "../components/Confirm";
import {
  DbGlyph,
  useDatabases,
  useSwitchDatabase,
} from "../components/Databases";
import { useToast } from "../components/Toast";
import { Empty, Skeleton } from "../components/ui";
import { useAuth } from "../auth/AuthContext";
import { api, serverUrl, type DatabaseInfo } from "../lib/api";
import { compactNumber, formatBytes, relativeTime } from "../lib/format";
import { useTabStatus } from "../workspace/workspace";

export default function DatabasesView() {
  const { database } = useAuth();
  const dbs = useDatabases();
  const { createDatabase } = useDialogs();
  const switchTo = useSwitchDatabase();
  const toast = useToast();
  const qc = useQueryClient();
  const [deleting, setDeleting] = useState<DatabaseInfo | null>(null);
  const items = [...(dbs.data?.items ?? [])].sort(
    (a, b) => Number(b.main) - Number(a.main) || a.name.localeCompare(b.name),
  );
  const canManage = !!dbs.data?.can_manage;
  useTabStatus(
    dbs.data
      ? `${items.length} database${items.length === 1 ? "" : "s"}`
      : null,
  );
  const base = serverUrl() || window.location.origin;

  return (
    <>
      <TopBar title="Databases" crumb="Server">
        {canManage && (
          <button className="btn sm primary" onClick={createDatabase}>
            <Plus size={14} /> New database
          </button>
        )}
      </TopBar>
      <div className="page">
        <div className="page-pad" style={{ maxWidth: 1200 }}>
          <p className="faint" style={{ margin: "0 0 18px", maxWidth: 680 }}>
            Every database is an isolated project with its own tables, users,
            row level security, API keys and backups. Pick one with the switcher
            in the title bar, or send <code>x-drix-database: name</code> (or{" "}
            <code>?db=name</code>) to the API.
          </p>
          {dbs.isLoading && (
            <div className="db-cards">
              <Skeleton h={150} />
              <Skeleton h={150} />
            </div>
          )}
          {dbs.isError && (
            <Empty icon={Database} title="Could not load databases">
              {(dbs.error as Error).message}
            </Empty>
          )}
          <div className="db-cards">
            {items.map((d) => {
              const current = d.name === database;
              return (
                <div
                  key={d.name}
                  className={`db-card ${current ? "current" : ""}`}
                >
                  <div className="row" style={{ gap: 10 }}>
                    <DbGlyph name={d.name} size={34} />
                    <div className="grow" style={{ minWidth: 0 }}>
                      <div className="row" style={{ gap: 6 }}>
                        <strong className="mono" style={{ fontSize: 14 }}>
                          {d.name}
                        </strong>
                        {d.main && <span className="badge">default</span>}
                        {current && <span className="badge accent">open</span>}
                      </div>
                      <div className="faint" style={{ fontSize: 12 }}>
                        {formatBytes(d.size_bytes)}
                        {d.created_at
                          ? ` · created ${relativeTime(d.created_at)}`
                          : ""}
                      </div>
                    </div>
                  </div>
                  <div className="db-card-stats">
                    <div>
                      <strong>{d.tables}</strong> tables
                    </div>
                    <div>
                      <strong>{compactNumber(d.rows)}</strong> rows
                    </div>
                    <div>
                      <strong>{d.users}</strong> users
                    </div>
                  </div>
                  <div className="row" style={{ gap: 6 }}>
                    {current ? (
                      <button className="btn sm" disabled>
                        Current
                      </button>
                    ) : (
                      <button
                        className="btn sm primary"
                        onClick={() => switchTo(d.name)}
                      >
                        Open <ArrowRight size={13} />
                      </button>
                    )}
                    <button
                      className="btn sm ghost"
                      title="Copy REST base URL"
                      onClick={() => {
                        navigator.clipboard?.writeText(
                          `${base}/v1/rest/<table>?db=${d.name}`,
                        );
                        toast.success("Copied REST URL");
                      }}
                    >
                      <Copy size={13} /> REST URL
                    </button>
                    <span className="grow" />
                    {canManage && !d.main && (
                      <button
                        className="btn sm ghost danger icon"
                        aria-label={`Delete ${d.name}`}
                        title="Delete database"
                        onClick={() => setDeleting(d)}
                      >
                        <Trash2 size={14} />
                      </button>
                    )}
                  </div>
                </div>
              );
            })}
            {canManage && (
              <button className="db-card db-card-new" onClick={createDatabase}>
                <Plus size={18} />
                <span>New database</span>
              </button>
            )}
          </div>
        </div>
      </div>

      <ConfirmDialog
        open={!!deleting}
        onOpenChange={(o) => !o && setDeleting(null)}
        title={`Delete database ${deleting?.name ?? ""}?`}
        danger
        confirmLabel="Delete database"
        requireText={deleting?.name}
        onConfirm={async () => {
          if (!deleting) return;
          try {
            if (deleting.name === database) await switchTo("main");
            const r = await api.deleteDatabase(deleting.name);
            try {
              localStorage.removeItem(`drix.workspace.v2:${deleting.name}`);
            } catch {
              /* storage unavailable */
            }
            toast.success(
              `Deleted ${r.deleted}`,
              `Files were moved to ${r.moved_to}`,
            );
            await qc.invalidateQueries({ queryKey: ["databases"] });
            setDeleting(null);
          } catch (e) {
            toast.error("Could not delete database", (e as Error).message);
          }
        }}
      >
        <p style={{ margin: 0 }}>
          All tables, users, API keys and backups of <strong>{deleting?.name}</strong> stop working immediately. The files are moved to the server's trash folder,
          so an administrator can still recover them by hand.
        </p>
      </ConfirmDialog>
    </>
  );
}

import { useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Archive, Download, History, Plus, RotateCcw, Trash2 } from "lucide-react";
import { TopBar } from "../components/Shell";
import { ConfirmDialog } from "../components/Confirm";
import { useToast } from "../components/Toast";
import { Empty, Skeleton, Spinner } from "../components/ui";
import { api, type Backup } from "../lib/api";
import { compactNumber, formatBytes, formatDateTime, relativeTime } from "../lib/format";

export default function BackupsPage() {
  const qc = useQueryClient();
  const toast = useToast();
  const list = useQuery({ queryKey: ["backups"], queryFn: api.backups });
  const [label, setLabel] = useState("");
  const [creating, setCreating] = useState(false);
  const [restore, setRestore] = useState<Backup | null>(null);
  const [del, setDel] = useState<Backup | null>(null);

  async function create() {
    setCreating(true);
    try {
      const b = await api.createBackup(label);
      toast.success("Snapshot created", `${formatBytes(b.size_bytes)} · ${b.tables} tables`);
      setLabel("");
      qc.invalidateQueries({ queryKey: ["backups"] });
    } catch (e) {
      toast.error("Backup failed", (e as Error).message);
    } finally {
      setCreating(false);
    }
  }

  return (
    <>
      <TopBar title="Backups" crumb="Platform" />
      <div className="page">
        <div className="page-pad" style={{ maxWidth: 1000 }}>
          <div className="card" style={{ marginBottom: 20 }}>
            <div className="card-body">
              <div className="row wrap" style={{ alignItems: "flex-end" }}>
                <div className="field grow" style={{ marginBottom: 0, minWidth: 220 }}>
                  <label>New snapshot</label>
                  <input className="input" placeholder="Label, e.g. Before migration" value={label} onChange={(e) => setLabel(e.target.value)} onKeyDown={(e) => e.key === "Enter" && create()} />
                </div>
                <button className="btn primary" onClick={create} disabled={creating}>
                  {creating ? <Spinner /> : <Plus size={14} />} Create snapshot
                </button>
              </div>
              <p className="hint" style={{ margin: "10px 0 0" }}>
                Snapshots are consistent online copies of the whole database. Writers pause for the copy; readers continue.
                {list.data && (list.data.auto_backup_hours > 0 ? ` Automatic snapshots run every ${list.data.auto_backup_hours} h.` : " Set auto_backup_hours in drix.toml for automatic snapshots.")}
              </p>
            </div>
          </div>

          {list.isLoading ? (
            <div className="stack">
              <Skeleton h={48} />
              <Skeleton h={48} />
            </div>
          ) : list.data?.items.length === 0 ? (
            <div className="card">
              <Empty icon={Archive} title="No snapshots yet">Create one before risky changes so you can roll back.</Empty>
            </div>
          ) : (
            <div className="card table-scroll">
              <table className="table">
                <thead>
                  <tr>
                    <th>Snapshot</th>
                    <th>Created</th>
                    <th>Size</th>
                    <th>Contents</th>
                    <th style={{ width: 120 }} />
                  </tr>
                </thead>
                <tbody>
                  {list.data?.items.map((b) => (
                    <tr key={b.id}>
                      <td>
                        <div className="row">
                          {b.automatic ? <History size={14} className="faint" /> : <Archive size={14} className="faint" />}
                          <div>
                            <div>{b.label}</div>
                            <div className="mono faint" style={{ fontSize: 11 }}>
                              {b.id}
                            </div>
                          </div>
                        </div>
                      </td>
                      <td>
                        <div>{relativeTime(b.created_at)}</div>
                        <div className="faint" style={{ fontSize: 11 }}>
                          {formatDateTime(b.created_at)}
                        </div>
                      </td>
                      <td className="num">{formatBytes(b.size_bytes)}</td>
                      <td className="muted">
                        {b.tables} tables · {compactNumber(b.rows)} rows
                      </td>
                      <td>
                        <div className="row" style={{ justifyContent: "flex-end", gap: 2 }}>
                          <button className="btn ghost sm icon" title="Restore" onClick={() => setRestore(b)} aria-label={`Restore ${b.id}`}>
                            <RotateCcw size={13} />
                          </button>
                          <button className="btn ghost sm icon" title="Download" onClick={() => api.downloadBackup(b.id).catch((e) => toast.error("Download failed", e.message))} aria-label={`Download ${b.id}`}>
                            <Download size={13} />
                          </button>
                          <button className="btn ghost sm icon" title="Delete" onClick={() => setDel(b)} aria-label={`Delete ${b.id}`}>
                            <Trash2 size={13} />
                          </button>
                        </div>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
        </div>
      </div>
      <ConfirmDialog
        open={!!restore}
        onOpenChange={(o) => !o && setRestore(null)}
        title="Restore this snapshot?"
        danger
        confirmLabel="Restore database"
        requireText="restore"
        onConfirm={async () => {
          try {
            await api.restoreBackup(restore!.id);
            toast.success("Database restored", restore!.label);
            qc.invalidateQueries();
          } catch (e) {
            toast.error("Restore failed", (e as Error).message);
          }
        }}
      >
        <div className="callout danger">
          The whole database is replaced with <strong>{restore?.label}</strong> from {restore && formatDateTime(restore.created_at)}. Changes made after that are lost. A safety snapshot of the current state is taken first.
        </div>
      </ConfirmDialog>
      <ConfirmDialog
        open={!!del}
        onOpenChange={(o) => !o && setDel(null)}
        title="Delete snapshot?"
        danger
        confirmLabel="Delete"
        onConfirm={async () => {
          try {
            await api.deleteBackup(del!.id);
            qc.invalidateQueries({ queryKey: ["backups"] });
            toast.success("Snapshot deleted");
          } catch (e) {
            toast.error("Failed", (e as Error).message);
          }
        }}
      >
        <p className="muted" style={{ margin: 0 }}>{del?.label} ({del && formatBytes(del.size_bytes)}) will be removed from disk.</p>
      </ConfirmDialog>
    </>
  );
}

import { useEffect, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { Download, LogOut, Monitor, Moon, Sun } from "lucide-react";
import { TopBar } from "../components/Shell";
import { Kbd, MOD } from "../components/ui";
import { api, serverLabel } from "../lib/api";
import { applyTheme, getThemePref, type ThemePref } from "../lib/theme";
import { formatBytes, formatDuration, formatNumber } from "../lib/format";
import { useAuth } from "../auth/AuthContext";

interface InstallEvent extends Event {
  prompt: () => Promise<void>;
}

export default function SettingsPage() {
  const { user, logout } = useAuth();
  const [theme, setTheme] = useState<ThemePref>(getThemePref());
  const health = useQuery({ queryKey: ["health"], queryFn: api.health });
  const metrics = useQuery({ queryKey: ["metrics"], queryFn: api.metrics, enabled: !!user?.superuser });
  const [install, setInstall] = useState<InstallEvent | null>(null);
  const standalone = window.matchMedia("(display-mode: standalone)").matches;

  useEffect(() => {
    const h = (e: Event) => {
      e.preventDefault();
      setInstall(e as InstallEvent);
    };
    window.addEventListener("beforeinstallprompt", h);
    return () => window.removeEventListener("beforeinstallprompt", h);
  }, []);

  const set = (t: ThemePref) => {
    setTheme(t);
    applyTheme(t);
  };

  return (
    <>
      <TopBar title="Settings" crumb="Platform" />
      <div className="page">
        <div className="page-pad" style={{ maxWidth: 760 }}>
          <div className="section-title">Appearance</div>
          <div className="card card-body">
            <div className="row wrap">
              <span className="grow">Theme</span>
              <div className="tabs" role="tablist">
                <button role="tab" aria-selected={theme === "system"} onClick={() => set("system")}>
                  <Monitor size={12} /> System
                </button>
                <button role="tab" aria-selected={theme === "light"} onClick={() => set("light")}>
                  <Sun size={12} /> Light
                </button>
                <button role="tab" aria-selected={theme === "dark"} onClick={() => set("dark")}>
                  <Moon size={12} /> Dark
                </button>
              </div>
            </div>
          </div>

          <div className="section-title">Account</div>
          <div className="card card-body">
            <dl className="kv">
              <dt>Signed in as</dt>
              <dd className="mono">{user?.user}</dd>
              <dt>Server</dt>
              <dd className="mono">{serverLabel()}</dd>
              <dt>Roles</dt>
              <dd className="row wrap" style={{ gap: 4 }}>
                {user?.roles.map((r) => (
                  <span key={r} className="badge mono">
                    {r}
                  </span>
                ))}
                {user?.superuser && <span className="badge accent">superuser</span>}
              </dd>
            </dl>
            <button className="btn danger" style={{ marginTop: 16 }} onClick={logout}>
              <LogOut size={14} /> Sign out
            </button>
          </div>

          <div className="section-title">Server</div>
          <div className="card card-body">
            <dl className="kv">
              <dt>Version</dt>
              <dd>DrixDB {health.data?.version ?? "…"}</dd>
              <dt>Uptime</dt>
              <dd>{health.data ? formatDuration(health.data.uptime_seconds) : "…"}</dd>
              {metrics.data && (
                <>
                  <dt>Data file</dt>
                  <dd>
                    {formatBytes(metrics.data.database.file_bytes)} · {formatNumber(metrics.data.database.pages)} pages of {formatBytes(metrics.data.database.page_size)}
                  </dd>
                  <dt>Write-ahead log</dt>
                  <dd>
                    {formatBytes(metrics.data.database.wal_bytes)} · {formatNumber(metrics.data.database.checkpoints)} checkpoints · {formatNumber(metrics.data.database.commits)} commits
                  </dd>
                  <dt>Open sessions</dt>
                  <dd>{metrics.data.connections.sessions}</dd>
                </>
              )}
            </dl>
          </div>

          <div className="section-title">Install the app</div>
          <div className="card card-body">
            {standalone ? (
              <p className="muted" style={{ margin: 0 }}>Drix DB is running as an installed app.</p>
            ) : (
              <>
                <p className="muted" style={{ marginTop: 0 }}>
                  Install Drix DB on your phone or desktop to open it like a native app. On iPhone and iPad, tap <strong>Share</strong> → <strong>Add to Home Screen</strong>. On Android and desktop Chrome or Edge, use the button below or the install icon in the address bar.
                </p>
                <button className="btn" disabled={!install} onClick={() => install?.prompt()}>
                  <Download size={14} /> {install ? "Install Drix DB" : "Install from your browser menu"}
                </button>
              </>
            )}
          </div>

          <div className="section-title">Keyboard shortcuts</div>
          <div className="card">
            <table className="table">
              <tbody>
                {[
                  [[MOD, "K"], "Command palette"],
                  [[MOD, "↵"], "Run query (selection or whole editor)"],
                  [[MOD, "S"], "Save query"],
                  [["Enter"], "Edit the selected cell"],
                  [["Esc"], "Cancel editing"],
                  [[MOD, "C"], "Copy the selected cell"],
                ].map(([keys, label]) => (
                  <tr key={label as string}>
                    <td>{label as string}</td>
                    <td style={{ textAlign: "right" }}>
                      <span className="row" style={{ justifyContent: "flex-end", gap: 4 }}>
                        {(keys as string[]).map((k) => (
                          <Kbd key={k}>{k}</Kbd>
                        ))}
                      </span>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </div>
      </div>
    </>
  );
}

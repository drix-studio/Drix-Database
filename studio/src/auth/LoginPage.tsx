import { useEffect, useState } from "react";
import { AlertCircle, ArrowRight, HardDrive, Server } from "lucide-react";
import { Logo } from "../components/Logo";
import { desktopServerInfo, hasStoredServer, isDesktop, serverUrl, setServerUrl, type DesktopServerInfo } from "../lib/api";
import { useAuth } from "./AuthContext";

export function LoginPage() {
  const { login } = useAuth();
  const [username, setUsername] = useState("admin");
  const [password, setPassword] = useState("");
  const [database, setDatabase] = useState("");
  const [server, setServer] = useState(serverUrl());
  const [showServer, setShowServer] = useState(Boolean(serverUrl()) && !isDesktop);
  const [local, setLocal] = useState<DesktopServerInfo | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (!isDesktop) return;
    desktopServerInfo().then((info) => {
      setLocal(info);
      if (!info) return;
      const target = hasStoredServer() ? serverUrl() : info.url;
      setServer(target);
      if (info.managed && info.admin_password && target === info.url) {
        setUsername(info.admin_user ?? "admin");
        setPassword(info.admin_password);
      }
    });
  }, []);

  async function submit(e: React.FormEvent) {
    e.preventDefault();
    setError(null);
    setBusy(true);
    setServerUrl(server);
    try {
      await login(username.trim(), password, database.trim() || undefined);
    } catch (err) {
      setError((err as Error).message);
    } finally {
      setBusy(false);
    }
  }

  const usingLocal = isDesktop && local && server.replace(/\/+$/, "") === local.url;

  return (
    <div className="login">
      <form className="login-card" onSubmit={submit}>
        <div className="brand">
          <Logo size={32} />
          <span className="brand-name" style={{ fontSize: 16 }}>
            Drix DB
          </span>
        </div>
        <h1>Sign in</h1>
        <p className="sub">Connect to your DrixDB server to manage data, security and realtime.</p>

        {usingLocal && local.error && (
          <div className="callout danger" style={{ marginBottom: 14 }}>
            <AlertCircle size={15} />
            <div>
              <strong>The local database could not start.</strong>
              <div>{local.error}</div>
            </div>
          </div>
        )}
        {usingLocal && !local.error && (
          <div className="callout" style={{ marginBottom: 14 }}>
            <HardDrive size={15} color="var(--green)" />
            <div>
              {local.managed ? (
                <>
                  <strong style={{ color: "var(--text)" }}>Local database running</strong>
                  <div className="hint" style={{ wordBreak: "break-all" }}>Data: {local.data_dir}</div>
                  {local.admin_password && <div className="hint">The admin password was generated on first launch and is filled in for you. It's saved in the app data folder.</div>}
                </>
              ) : (
                <>
                  <strong style={{ color: "var(--text)" }}>Connected to the server on {local.url.replace("http://", "")}</strong>
                  <div className="hint">A drixd server was already running, so the app is using it.</div>
                </>
              )}
            </div>
          </div>
        )}

        {showServer ? (
          <div className="field">
            <label htmlFor="server">Server URL</label>
            <input id="server" className="input" placeholder="https://db.example.com" value={server} onChange={(e) => setServer(e.target.value)} />
            <span className="hint">{isDesktop ? `Use ${local?.url ?? "http://127.0.0.1:7070"} for the local database.` : `Leave empty to use this host (${window.location.host}).`}</span>
          </div>
        ) : null}
        {showServer && (
          <div className="field">
            <label htmlFor="database">Database</label>
            <input
              id="database"
              className="input mono"
              placeholder="main"
              value={database}
              onChange={(e) => setDatabase(e.target.value.toLowerCase())}
              autoCapitalize="none"
              autoComplete="off"
              spellCheck={false}
            />
            <span className="hint">Users of other databases sign in here. Server admins sign in to main and can switch from the title bar.</span>
          </div>
        )}
        <div className="field">
          <label htmlFor="user">Username</label>
          <input id="user" className="input" autoComplete="username" value={username} onChange={(e) => setUsername(e.target.value)} autoCapitalize="none" />
        </div>
        <div className="field">
          <label htmlFor="pass">Password</label>
          <input id="pass" className="input" type="password" autoComplete="current-password" value={password} onChange={(e) => setPassword(e.target.value)} autoFocus />
        </div>
        {error && (
          <div className="callout danger" style={{ marginBottom: 14 }}>
            {error}
          </div>
        )}
        <button className="btn primary" disabled={busy || !password}>
          {busy ? "Signing in…" : "Continue"} {!busy && <ArrowRight size={15} />}
        </button>
        {!showServer && (
          <button type="button" className="btn ghost sm" style={{ marginTop: 12, width: "auto" }} onClick={() => setShowServer(true)}>
            <Server size={13} /> Another server or database
          </button>
        )}
      </form>
    </div>
  );
}

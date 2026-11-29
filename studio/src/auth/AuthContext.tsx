import { createContext, useCallback, useContext, useEffect, useState, type ReactNode } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { api, currentDatabase, getToken, MAIN_DB, onUnauthorized, setCurrentDatabase, setToken, type Identity } from "../lib/api";
import { realtime } from "../lib/realtime";
import { markDatabaseSwitch } from "../workspace/workspace";

interface AuthState {
  user: Identity | null;
  ready: boolean;
  /** The database (project) the Studio is working in. */
  database: string;
  /** Server administrators can create, delete and switch between all databases. */
  serverAdmin: boolean;
  login: (u: string, p: string, database?: string) => Promise<void>;
  logout: () => void;
  switchDatabase: (name: string) => Promise<void>;
}

const Ctx = createContext<AuthState>({
  user: null,
  ready: false,
  database: MAIN_DB,
  serverAdmin: false,
  login: async () => {},
  logout: () => {},
  switchDatabase: async () => {},
});

export function AuthProvider({ children }: { children: ReactNode }) {
  const [user, setUser] = useState<Identity | null>(null);
  const [ready, setReady] = useState(false);
  const [database, setDatabase] = useState(currentDatabase());
  const [serverAdmin, setServerAdmin] = useState(false);
  const qc = useQueryClient();

  const logout = useCallback(() => {
    setToken(null);
    setUser(null);
    setServerAdmin(false);
    realtime.disconnect();
    qc.clear();
  }, [qc]);

  useEffect(() => {
    onUnauthorized(logout);
    if (!getToken()) {
      setReady(true);
      return;
    }
    api
      .me()
      .then((r) => {
        setUser(r.user);
        setServerAdmin(r.server_admin);
        setDatabase(r.database);
      })
      .catch(async () => {
        // The saved database may have been deleted: fall back to the token's own database.
        if (currentDatabase() !== MAIN_DB) {
          setCurrentDatabase(null);
          try {
            const r = await api.me();
            setUser(r.user);
            setServerAdmin(r.server_admin);
            setDatabase(r.database);
            return;
          } catch {
            /* fall through */
          }
        }
        setToken(null);
      })
      .finally(() => setReady(true));
  }, [logout]);

  const login = useCallback(async (u: string, p: string, db?: string) => {
    const r = await api.login(u, p, db);
    setToken(r.token);
    setCurrentDatabase(r.database);
    setDatabase(r.database);
    setServerAdmin(r.server_admin);
    setUser(r.user);
  }, []);

  const switchDatabase = useCallback(
    async (name: string) => {
      const prev = currentDatabase();
      if (name === prev) return;
      setCurrentDatabase(name);
      try {
        const r = await api.me();
        realtime.disconnect();
        qc.clear();
        markDatabaseSwitch();
        setUser(r.user);
        setDatabase(r.database);
      } catch (e) {
        setCurrentDatabase(prev);
        throw e;
      }
    },
    [qc],
  );

  return <Ctx.Provider value={{ user, ready, database, serverAdmin, login, logout, switchDatabase }}>{children}</Ctx.Provider>;
}

export const useAuth = () => useContext(Ctx);

import { useEffect, useState, useSyncExternalStore } from "react";
import { useQuery } from "@tanstack/react-query";
import { api } from "./api";
import { realtime, type ChangeMessage, type RealtimeStatus } from "./realtime";

export function useSchema() {
  return useQuery({ queryKey: ["schema"], queryFn: api.schema, staleTime: 10_000 });
}

export function useMediaQuery(q: string): boolean {
  return useSyncExternalStore(
    (cb) => {
      const m = window.matchMedia(q);
      m.addEventListener("change", cb);
      return () => m.removeEventListener("change", cb);
    },
    () => window.matchMedia(q).matches,
  );
}

export const useIsMobile = () => useMediaQuery("(max-width: 767px)");

export function useLocalStorage<T>(key: string, initial: T): [T, (v: T | ((p: T) => T)) => void] {
  const [value, setValue] = useState<T>(() => {
    try {
      const raw = localStorage.getItem(key);
      return raw ? (JSON.parse(raw) as T) : initial;
    } catch {
      return initial;
    }
  });
  useEffect(() => {
    try {
      localStorage.setItem(key, JSON.stringify(value));
    } catch {
      /* ignore */
    }
  }, [key, value]);
  return [value, setValue];
}

export function useRealtime(table: string | null, handler: (m: ChangeMessage) => void, enabled = true) {
  useEffect(() => {
    if (!table || !enabled) return;
    return realtime.subscribe(table, handler);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [table, enabled]);
}

export function useRealtimeStatus(): RealtimeStatus {
  const [s, set] = useState<RealtimeStatus>(realtime.status);
  useEffect(() => {
    const off = realtime.onStatus(set);
    return () => {
      off();
    };
  }, []);
  return s;
}

export function useDebounced<T>(value: T, ms = 250): T {
  const [v, set] = useState(value);
  useEffect(() => {
    const t = setTimeout(() => set(value), ms);
    return () => clearTimeout(t);
  }, [value, ms]);
  return v;
}

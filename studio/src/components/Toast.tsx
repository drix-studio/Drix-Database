import { CheckCircle2, AlertCircle, Info } from "lucide-react";
import { createContext, useCallback, useContext, useState, type ReactNode } from "react";

type Kind = "success" | "error" | "info";
interface ToastItem {
  id: number;
  kind: Kind;
  title: string;
  desc?: string;
}

const Ctx = createContext<(kind: Kind, title: string, desc?: string) => void>(() => {});

export function ToastProvider({ children }: { children: ReactNode }) {
  const [items, setItems] = useState<ToastItem[]>([]);
  const push = useCallback((kind: Kind, title: string, desc?: string) => {
    const id = Date.now() + Math.random();
    setItems((x) => [...x.slice(-3), { id, kind, title, desc }]);
    setTimeout(() => setItems((x) => x.filter((t) => t.id !== id)), kind === "error" ? 7000 : 3500);
  }, []);
  return (
    <Ctx.Provider value={push}>
      {children}
      <div className="toasts" role="status" aria-live="polite">
        {items.map((t) => (
          <div key={t.id} className="toast">
            {t.kind === "success" && <CheckCircle2 size={16} color="var(--green)" />}
            {t.kind === "error" && <AlertCircle size={16} color="var(--red)" />}
            {t.kind === "info" && <Info size={16} color="var(--blue)" />}
            <div className="grow">
              <div className="title">{t.title}</div>
              {t.desc && <div className="desc">{t.desc}</div>}
            </div>
          </div>
        ))}
      </div>
    </Ctx.Provider>
  );
}

export function useToast() {
  const push = useContext(Ctx);
  return {
    success: (title: string, desc?: string) => push("success", title, desc),
    error: (title: string, desc?: string) => push("error", title, desc),
    info: (title: string, desc?: string) => push("info", title, desc),
  };
}

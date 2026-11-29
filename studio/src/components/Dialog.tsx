import * as RD from "@radix-ui/react-dialog";
import { X } from "lucide-react";
import type { ReactNode } from "react";

export function Dialog({
  open,
  onOpenChange,
  title,
  description,
  children,
  footer,
  wide,
}: {
  open: boolean;
  onOpenChange: (o: boolean) => void;
  title: string;
  description?: ReactNode;
  children?: ReactNode;
  footer?: ReactNode;
  wide?: boolean;
}) {
  return (
    <RD.Root open={open} onOpenChange={onOpenChange}>
      <RD.Portal>
        <RD.Overlay className="overlay" />
        <RD.Content className={`dialog ${wide ? "wide" : ""}`} aria-describedby={undefined}>
          <div className="dialog-head row">
            <div className="grow">
              <RD.Title asChild>
                <h2>{title}</h2>
              </RD.Title>
              {description && <p>{description}</p>}
            </div>
            <RD.Close asChild>
              <button className="btn ghost icon sm" aria-label="Close">
                <X size={15} />
              </button>
            </RD.Close>
          </div>
          {children && <div className="dialog-body">{children}</div>}
          {footer && <div className="dialog-foot">{footer}</div>}
        </RD.Content>
      </RD.Portal>
    </RD.Root>
  );
}

export function Sheet({ open, onOpenChange, title, children, footer }: { open: boolean; onOpenChange: (o: boolean) => void; title: string; children: ReactNode; footer?: ReactNode }) {
  return (
    <RD.Root open={open} onOpenChange={onOpenChange}>
      <RD.Portal>
        <RD.Overlay className="overlay" />
        <RD.Content className="sheet" aria-describedby={undefined}>
          <div className="view-header">
            <RD.Title asChild>
              <h1>{title}</h1>
            </RD.Title>
            <div className="spacer" />
            <RD.Close asChild>
              <button className="btn ghost icon" aria-label="Close">
                <X size={16} />
              </button>
            </RD.Close>
          </div>
          <div className="sheet-body">{children}</div>
          {footer && <div className="dialog-foot">{footer}</div>}
        </RD.Content>
      </RD.Portal>
    </RD.Root>
  );
}

/** Panel that slides in from the right for forms (create table, policies, users, …). */
export function Drawer({
  open,
  onOpenChange,
  title,
  description,
  icon,
  children,
  footer,
  width = 560,
}: {
  open: boolean;
  onOpenChange: (o: boolean) => void;
  title: string;
  description?: ReactNode;
  icon?: ReactNode;
  children?: ReactNode;
  footer?: ReactNode;
  width?: number;
}) {
  return (
    <RD.Root open={open} onOpenChange={onOpenChange}>
      <RD.Portal>
        <RD.Overlay className="overlay drawer-overlay" />
        <RD.Content
          className="drawer"
          style={{ ["--drawer-w" as string]: `${width}px` }}
          aria-describedby={undefined}
          onOpenAutoFocus={(e) => {
            // focus the first field of the form instead of the close button
            const root = e.currentTarget as HTMLElement | null;
            const field =
              root?.querySelector<HTMLElement>(".drawer-body [data-autofocus]:not(:disabled)") ??
              root?.querySelector<HTMLElement>(
                ".drawer-body input:not([type=checkbox]):not(:disabled), .drawer-body textarea:not(:disabled), .drawer-body select:not(:disabled)",
              );
            if (field) {
              e.preventDefault();
              field.focus();
            }
          }}
        >
          <div className="drawer-head">
            {icon && <span className="drawer-icon">{icon}</span>}
            <div className="grow">
              <RD.Title asChild>
                <h2>{title}</h2>
              </RD.Title>
              {description && <p>{description}</p>}
            </div>
            <RD.Close asChild>
              <button className="btn ghost icon sm" aria-label="Close">
                <X size={16} />
              </button>
            </RD.Close>
          </div>
          <div className="drawer-body">{children}</div>
          {footer && <div className="drawer-foot">{footer}</div>}
        </RD.Content>
      </RD.Portal>
    </RD.Root>
  );
}

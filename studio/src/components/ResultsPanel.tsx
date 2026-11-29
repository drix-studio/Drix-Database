import { useEffect, useMemo, useState } from "react";
import { AlertCircle, CheckCircle2, Download, FileJson, Rows3, Terminal } from "lucide-react";
import type { SqlResponse, StatementResult } from "../lib/api";
import { download, formatMs, toCsv } from "../lib/format";
import { DataGrid, RowCards } from "./DataGrid";
import { ExplainTree } from "./ExplainTree";
import { Empty, Spinner } from "./ui";
import { useIsMobile } from "../lib/hooks";

function label(r: StatementResult, i: number) {
  if (r.kind === "rows") return `Result ${i + 1}`;
  if (r.kind === "explain") return "Plan";
  return null;
}

export function ResultsPanel({ response, running, error }: { response: SqlResponse | null; running: boolean; error: string | null }) {
  const tabs = useMemo(() => (response?.results ?? []).map((r, i) => ({ r, i, label: label(r, i) })).filter((t) => t.label), [response]);
  const [tab, setTab] = useState<number | "messages">("messages");
  const mobile = useIsMobile();

  useEffect(() => {
    if (!response) return;
    const lastData = [...tabs].reverse()[0];
    const hasError = response.results.some((r) => r.kind === "error");
    setTab(hasError || !lastData ? "messages" : lastData.i);
  }, [response, tabs]);

  if (running && !response) {
    return (
      <div className="results">
        <div className="empty">
          <Spinner />
          <p>Running query…</p>
        </div>
      </div>
    );
  }
  if (error) {
    return (
      <div className="results">
        <div className="message-log">
          <div className="callout danger">{error}</div>
        </div>
      </div>
    );
  }
  if (!response) {
    return (
      <div className="results">
        <Empty icon={Terminal} title="Run a query to see results">
          Press <span className="inline-code">⌘ Enter</span> to run the selection, or the whole editor if nothing is selected.
        </Empty>
      </div>
    );
  }

  const current = typeof tab === "number" ? response.results[tab] : null;
  const errors = response.results.filter((r) => r.kind === "error").length;

  return (
    <div className="results">
      <div className="row" style={{ borderBottom: "1px solid var(--border)", paddingRight: 12, flex: "none" }}>
        <div className="utabs grow" style={{ borderBottom: "none" }} role="tablist">
          {tabs.map((t) => (
            <button key={t.i} role="tab" aria-selected={tab === t.i} onClick={() => setTab(t.i)}>
              <Rows3 size={13} /> {t.label}
            </button>
          ))}
          <button role="tab" aria-selected={tab === "messages"} onClick={() => setTab("messages")}>
            {errors ? <AlertCircle size={13} color="var(--red)" /> : <CheckCircle2 size={13} color="var(--green)" />} Messages
          </button>
        </div>
        {running && <Spinner />}
        {current?.kind === "rows" && (
          <>
            <span className="faint num desktop-only" style={{ fontSize: 12 }}>
              {current.row_count.toLocaleString("en-US")} rows · {formatMs(current.elapsed_ms)}
            </span>
            <button
              className="btn ghost sm"
              title="Export CSV"
              onClick={() => download("result.csv", toCsv(current.columns.map((c) => c.name), current.rows), "text/csv")}
            >
              <Download size={13} /> CSV
            </button>
            <button
              className="btn ghost sm icon"
              title="Export JSON"
              onClick={() =>
                download(
                  "result.json",
                  JSON.stringify(current.rows.map((r) => Object.fromEntries(current.columns.map((c, i) => [c.name, r[i]]))), null, 2),
                  "application/json",
                )
              }
            >
              <FileJson size={13} />
            </button>
          </>
        )}
      </div>
      {current?.kind === "rows" &&
        (current.rows.length === 0 ? (
          <Empty icon={Rows3} title="No rows">
            The query ran successfully but returned no rows.
          </Empty>
        ) : mobile ? (
          <div style={{ overflow: "auto", flex: 1 }}>
            <RowCards columns={current.columns.map((c) => ({ name: c.name, type: c.type }))} rows={current.rows} />
          </div>
        ) : (
          <DataGrid columns={current.columns.map((c) => ({ name: c.name, type: c.type }))} rows={current.rows} />
        ))}
      {current?.kind === "rows" && current.truncated && (
        <div className="statusbar">Showing the first {current.rows.length.toLocaleString("en-US")} of {current.row_count.toLocaleString("en-US")} rows. Add a LIMIT to page through results.</div>
      )}
      {current?.kind === "explain" && (
        <div style={{ overflow: "auto", flex: 1 }}>
          <ExplainTree plan={current.plan} />
          {current.text.includes("Execution Time") && (
            <pre className="code" style={{ margin: "0 16px 16px" }}>
              {current.text.split("\n").filter((l) => /^(Rows|Execution|Rows scanned)/.test(l)).join("\n")}
            </pre>
          )}
        </div>
      )}
      {tab === "messages" && (
        <div className="message-log" style={{ flex: 1 }}>
          {response.warning && <div className="callout warn" style={{ marginBottom: 10 }}>{response.warning}</div>}
          {response.results.map((r, i) => (
            <div key={i} className="line">
              <span className="faint num" style={{ width: 70, flex: "none", textAlign: "right" }}>
                {formatMs(r.elapsed_ms)}
              </span>
              {r.kind === "error" ? (
                <span style={{ color: "var(--red)" }}>
                  ERROR: {r.error.message}
                  <div className="faint" style={{ marginTop: 2 }}>{r.sql.slice(0, 200)}</div>
                </span>
              ) : (
                <span>
                  {r.kind === "rows" && <>SELECT {r.row_count}</>}
                  {r.kind === "command" && (
                    <>
                      {r.tag}
                      {["INSERT", "UPDATE", "DELETE"].includes(r.tag) && ` ${r.rows_affected}`}
                      {r.message && <span className="faint"> — {r.message}</span>}
                    </>
                  )}
                  {r.kind === "explain" && <>EXPLAIN</>}
                  <span className="faint"> {r.sql.length > 90 ? r.sql.slice(0, 90) + "…" : r.sql}</span>
                </span>
              )}
            </div>
          ))}
          {response.in_transaction && <div className="callout accent" style={{ marginTop: 10 }}>A transaction is open.</div>}
        </div>
      )}
    </div>
  );
}

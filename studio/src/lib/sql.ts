import type { DataType } from "./api";

const RESERVED = new Set(
  "select from where group order by having limit offset and or not null true false insert into values update set delete create drop table join left right inner outer cross on as is in between like ilike case when then else end distinct union returning exists primary references default asc desc with using check unique all cast full natural user".split(" "),
);

export function quoteIdent(name: string): string {
  return /^[a-z_][a-z0-9_]*$/.test(name) && !RESERVED.has(name) ? name : `"${name.replace(/"/g, '""')}"`;
}

export function quoteLiteral(v: string): string {
  return `'${v.replace(/'/g, "''")}'`;
}

/** SQL literal for a value typed into the Studio (strings are coerced by the server). */
export function toSqlLiteral(value: unknown, type?: DataType | null): string {
  if (value === null || value === undefined) return "NULL";
  if (typeof value === "boolean") return value ? "TRUE" : "FALSE";
  if (typeof value === "number") return Number.isFinite(value) ? String(value) : "NULL";
  if (typeof value === "object") return quoteLiteral(JSON.stringify(value));
  const s = String(value);
  if (type === "bool") {
    const l = s.trim().toLowerCase();
    if (["true", "t", "1", "yes"].includes(l)) return "TRUE";
    if (["false", "f", "0", "no"].includes(l)) return "FALSE";
  }
  return quoteLiteral(s);
}

export const SQL_TYPES = ["TEXT", "INT", "BIGINT", "SERIAL", "BIGSERIAL", "FLOAT", "DECIMAL", "BOOL", "TIMESTAMP", "DATE", "UUID", "JSON", "BYTES"];

export function isNumericType(t?: DataType | null) {
  return t === "int" || t === "bigint" || t === "float" || t === "decimal";
}

/** Statement under the cursor / selection helpers for the editor. */
export function splitStatements(sql: string): { text: string; from: number; to: number }[] {
  const out: { text: string; from: number; to: number }[] = [];
  let start = 0;
  let i = 0;
  let sq = false, dq = false, dollar = false, line = false, block = false;
  while (i < sql.length) {
    const c = sql[i], n = sql[i + 1];
    if (line) { if (c === "\n") line = false; i++; continue; }
    if (block) { if (c === "*" && n === "/") { block = false; i += 2; continue; } i++; continue; }
    if (!sq && !dq && !dollar) {
      if (c === "-" && n === "-") { line = true; i += 2; continue; }
      if (c === "/" && n === "*") { block = true; i += 2; continue; }
    }
    if (c === "'" && !dq && !dollar) sq = !sq;
    else if (c === '"' && !sq && !dollar) dq = !dq;
    else if (c === "$" && n === "$" && !sq && !dq) { dollar = !dollar; i += 2; continue; }
    else if (c === ";" && !sq && !dq && !dollar) {
      out.push({ text: sql.slice(start, i), from: start, to: i });
      start = i + 1;
    }
    i++;
  }
  if (sql.slice(start).trim()) out.push({ text: sql.slice(start), from: start, to: sql.length });
  return out.filter((s) => s.text.replace(/--.*$/gm, "").trim());
}

import type { Answer, Bundle, BundleItem, Claim, Flag } from "./commands";

export type ViewKind = "table" | "board" | "text";

export type TableColumn = { key: string; label: string };

export type TableCell = string | boolean | null;

export type TableRow = {
  cells: Record<string, TableCell>;
  citeIds: string[];
};

export type AnswerView = {
  kind: ViewKind;
  summary: string;
  summaryFlag: Flag | null;
  columns: TableColumn[];
  rows: TableRow[];
  claims: Claim[];
};

export type ClaimPresentation = {
  text: string;
  flag: Flag | null;
  struck: boolean;
  showNoSource: boolean;
  citeIds: string[];
  warnUnconfirmed: boolean;
};

const PREFERRED_KEYS = [
  "person",
  "owner",
  "title",
  "item",
  "working_on",
  "text",
  "status",
  "since",
  "open_since",
  "when",
  "due",
  "date",
  "project",
  "confirmed",
  "id",
];

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return !!value && typeof value === "object" && !Array.isArray(value);
}

function cellString(value: unknown): TableCell {
  if (value == null) return null;
  if (typeof value === "boolean") return value;
  if (typeof value === "string" || typeof value === "number") return String(value);
  try {
    return JSON.stringify(value);
  } catch {
    return String(value);
  }
}

function labelFor(key: string): string {
  return key
    .replace(/_/g, " ")
    .replace(/\b\w/g, (c) => c.toUpperCase());
}

function orderKeys(keys: string[]): string[] {
  const preferred = PREFERRED_KEYS.filter((k) => keys.includes(k));
  const rest = keys.filter((k) => !PREFERRED_KEYS.includes(k)).sort();
  return [...preferred, ...rest];
}

function rowCitations(row: Record<string, unknown>): string[] {
  const ids = new Set<string>();
  if (typeof row.id === "string" && /^(row:|[fn]_)/.test(row.id)) ids.add(row.id);
  for (const source of [row.cite, row.cites, row.citeIds]) {
    for (const id of Array.isArray(source) ? source : [source]) {
      if (typeof id === "string" && id) ids.add(id);
    }
  }
  return [...ids];
}

function rowsFromObjectArray(list: unknown[]): { columns: TableColumn[]; rows: TableRow[] } | null {
  const objects = list.filter(isPlainObject);
  if (objects.length === 0) return null;
  const keySet = new Set<string>();
  for (const obj of objects) {
    for (const key of Object.keys(obj)) {
      if (key === "cites" || key === "cite" || key === "citeIds") continue;
      if (key === "id" && typeof obj.id === "string" && /^(row:|[fn]_)/.test(obj.id)) continue;
      keySet.add(key);
    }
  }
  const keys = orderKeys([...keySet]);
  if (keys.length === 0) return null;
  const columns = keys.map((key) => ({ key, label: labelFor(key) }));
  const rows: TableRow[] = objects.map((obj) => {
    const cells: Record<string, TableCell> = {};
    for (const key of keys) cells[key] = cellString(obj[key]);
    return { cells, citeIds: rowCitations(obj) };
  });
  return { columns, rows };
}

function extractRowArray(data: Record<string, unknown>): unknown[] | null {
  for (const key of ["items", "rows"]) {
    const value = data[key];
    if (Array.isArray(value) && value.some(isPlainObject)) return value;
  }
  return null;
}

function columnsPlusRows(data: Record<string, unknown>): { columns: TableColumn[]; rows: TableRow[] } | null {
  const cols = data.columns;
  const rowsRaw = data.rows;
  if (!Array.isArray(cols) || !Array.isArray(rowsRaw)) return null;
  const columns: TableColumn[] = [];
  for (const col of cols) {
    if (typeof col === "string") {
      columns.push({ key: col, label: labelFor(col) });
      continue;
    }
    if (isPlainObject(col) && typeof col.key === "string") {
      columns.push({
        key: col.key,
        label: typeof col.label === "string" ? col.label : labelFor(col.key),
      });
    }
  }
  if (columns.length === 0) return null;
  const rows: TableRow[] = [];
  for (const row of rowsRaw) {
    if (Array.isArray(row)) {
      const cells: Record<string, TableCell> = {};
      columns.forEach((col, i) => {
        cells[col.key] = cellString(row[i]);
      });
      rows.push({ cells, citeIds: [] });
      continue;
    }
    if (!isPlainObject(row)) continue;
    const cells: Record<string, TableCell> = {};
    for (const col of columns) cells[col.key] = cellString(row[col.key]);
    rows.push({ cells, citeIds: rowCitations(row) });
  }
  return rows.length ? { columns, rows } : null;
}

function hasStatusOrPerson(columns: TableColumn[]): boolean {
  return columns.some((c) =>
    /^(status|person|owner|assignee)$/i.test(c.key) || /status|person|owner/i.test(c.label),
  );
}

function statusFromText(text: string): string | null {
  const m = text.match(/\b(in_progress|open|done|blocked|active|stale)\b/i);
  return m ? m[1] : null;
}

function synthesizeFromBundle(answer: Answer, bundle: Bundle): { columns: TableColumn[]; rows: TableRow[] } | null {
  const byId = new Map(bundle.items.map((item) => [item.id, item]));
  const seen = new Set<string>();
  const items: BundleItem[] = [];
  for (const claim of answer.claims) {
    for (const cite of claim.cites ?? []) {
      if (seen.has(cite)) continue;
      const item = byId.get(cite);
      if (!item) continue;
      seen.add(cite);
      items.push(item);
    }
  }
  if (items.length === 0) return null;

  const keys = ["title", "owner", "project", "status", "date", "due", "details", "action", "confirmed"]
    .filter((key) => {
      if (key === "action") return new Set(items.map((item) => item.fields?.action)).size > 1;
      if (["title", "date", "status", "confirmed"].includes(key)) return true;
      if (["owner", "project"].includes(key)) return items.some(item => item.fields && key in item.fields);
      return items.some(item => item.fields?.[key]);
    });
  const columns = keys.map((key) => ({ key, label: labelFor(key) }));
  const rows: TableRow[] = items.map((item) => ({
    cells: {
      title: item.text || item.id,
      date: item.date,
      status: item.fields ? null : statusFromText(item.text),
      confirmed: item.confirmed,
      ...item.fields,
    },
    citeIds: [item.id],
  }));
  return { columns, rows };
}

function sortByDate(rows: TableRow[]): TableRow[] {
  return [...rows].sort((a, b) => {
    const da = typeof a.cells.date === "string" ? a.cells.date : "";
    const db = typeof b.cells.date === "string" ? b.cells.date : "";
    if (!da && !db) return 0;
    if (!da) return 1;
    if (!db) return -1;
    return da < db ? -1 : da > db ? 1 : 0;
  });
}

function textView(answer: Answer): AnswerView {
  return {
    kind: "text",
    summary: answer.summary ?? "",
    summaryFlag: answer.summary_flag ?? null,
    columns: [],
    rows: [],
    claims: answer.claims ?? [],
  };
}

/** Map ask `{ answer, bundle }` to a code-drawn view model. Never throws. */
export function buildAnswerView(answer: Answer, bundle: Bundle): AnswerView {
  try {
    const hint = (answer.suggested_view ?? "").toLowerCase();
    if (hint === "text" || hint.endsWith("/text")) {
      return textView(answer);
    }

    let table: { columns: TableColumn[]; rows: TableRow[] } | null = null;
    const data = answer.data;

    if (isPlainObject(data)) {
      table = columnsPlusRows(data);
      if (!table) {
        const list = extractRowArray(data);
        if (list) table = rowsFromObjectArray(list);
      }
    }

    if (!table) {
      table = synthesizeFromBundle(answer, bundle ?? { items: [], truncated: null });
    }

    if (!table || table.rows.length === 0) {
      return textView(answer);
    }

    if (hint.includes("timeline")) {
      table = { ...table, rows: sortByDate(table.rows) };
    }

    let kind: ViewKind = "table";
    if (hint.includes("board") && hasStatusOrPerson(table.columns)) {
      kind = "board";
    }

    return {
      kind,
      summary: answer.summary ?? "",
      summaryFlag: answer.summary_flag ?? null,
      columns: table.columns,
      rows: table.rows,
      claims: answer.claims ?? [],
    };
  } catch {
    return textView(answer);
  }
}

export function presentClaim(claim: Claim): ClaimPresentation {
  const flag = claim.flag ?? null;
  const unsupported = flag === "unsupported";
  return {
    text: claim.text,
    flag,
    struck: unsupported,
    showNoSource: unsupported,
    citeIds: unsupported ? [] : (claim.cites ?? []),
    warnUnconfirmed: flag === "unconfirmed",
  };
}

/** Resolve a fact id for Wrong? retract/replace. */
export function resolveFactId(citeId: string, bundle: Bundle): string | null {
  if (citeId.startsWith("f_")) return citeId;
  const item = bundle.items.find((b) => b.id === citeId);
  if (!item || item.facts.length === 0) return null;
  return item.facts[0] ?? null;
}

export function findBundleItem(citeId: string, bundle: Bundle): BundleItem | null {
  return bundle.items.find((b) => b.id === citeId) ?? null;
}

export function citedFactIds(answer: Answer, bundle: Bundle): Set<string> {
  const ids = new Set<string>();
  for (const claim of answer.claims ?? []) {
    for (const cite of claim.cites ?? []) {
      const fact = resolveFactId(cite, bundle);
      if (fact) ids.add(fact);
      if (cite.startsWith("f_")) ids.add(cite);
    }
  }
  return ids;
}

export function answerToMarkdown(view: AnswerView): string {
  const lines: string[] = [];
  if (view.summary) {
    const flag = view.summaryFlag ? ` [${view.summaryFlag}]` : "";
    lines.push(`${view.summary}${flag}`, "");
  }
  if (view.kind !== "text" && view.rows.length > 0) {
    lines.push(view.columns.map((c) => c.label).join(" | "));
    lines.push(view.columns.map(() => "---").join(" | "));
    for (const row of view.rows) {
      lines.push(view.columns.map((c) => String(row.cells[c.key] ?? "")).join(" | "));
    }
    lines.push("");
  }
  if (view.claims.length) {
    lines.push("## Claims");
    for (const claim of view.claims) {
      const p = presentClaim(claim);
      const flag = p.flag ? ` [${p.flag}]` : "";
      const cites = p.citeIds.length ? ` (${p.citeIds.join(", ")})` : p.showNoSource ? " (no source)" : "";
      lines.push(`- ${p.text}${flag}${cites}`);
    }
  }
  return lines.join("\n").trim() + "\n";
}

export function answerToCsv(view: AnswerView): string | null {
  if (view.kind === "text" || view.rows.length === 0) return null;
  const escape = (v: TableCell) => {
    const s = v == null ? "" : String(v);
    if (/[",\n]/.test(s)) return `"${s.replace(/"/g, '""')}"`;
    return s;
  };
  const lines = [view.columns.map((c) => escape(c.label)).join(",")];
  for (const row of view.rows) {
    lines.push(view.columns.map((c) => escape(row.cells[c.key] ?? null)).join(","));
  }
  return lines.join("\n") + "\n";
}

export function answerToHtml(view: AnswerView): string {
  const esc = (s: string) =>
    s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");
  const parts: string[] = [
    "<!doctype html><html><head><meta charset=\"utf-8\"><title>Pith answer</title></head><body>",
  ];
  if (view.summary) parts.push(`<p>${esc(view.summary)}</p>`);
  if (view.kind !== "text" && view.rows.length > 0) {
    parts.push("<table><thead><tr>");
    for (const col of view.columns) parts.push(`<th>${esc(col.label)}</th>`);
    parts.push("</tr></thead><tbody>");
    for (const row of view.rows) {
      parts.push("<tr>");
      for (const col of view.columns) {
        parts.push(`<td>${esc(String(row.cells[col.key] ?? ""))}</td>`);
      }
      parts.push("</tr>");
    }
    parts.push("</tbody></table>");
  }
  if (view.claims.length) {
    parts.push("<h2>Claims</h2><ul>");
    for (const claim of view.claims) {
      const p = presentClaim(claim);
      const style = p.struck ? ' style="text-decoration:line-through;color:#666"' : "";
      const flag = p.flag ? ` [${p.flag}]` : "";
      const cites = p.citeIds.length ? ` (${p.citeIds.map(esc).join(", ")})` : "";
      parts.push(`<li${style}>${esc(p.text)}${esc(flag)}${cites}</li>`);
    }
    parts.push("</ul>");
  }
  parts.push("</body></html>");
  return parts.join("");
}

export const REPLACE_FIELDS = ["owner", "status", "when", "due", "project"] as const;

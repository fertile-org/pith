import { singleFact } from "./answerEdits";
import type { AnswerView, TableCell, TableRow } from "./answerView";
import type { Bundle, EditTarget, Targets } from "./commands";

export type WorkRow = TableRow & {
  work?: {
    primary: string;
    secondary: string;
    manual: boolean;
    fields: Record<string, string>;
  };
};

function present(value: TableCell | undefined) {
  return value != null && (typeof value !== "string" || !!value.trim());
}

function value(row: TableRow, target: EditTarget, field: string) {
  if (field === "when" && "date" in row.cells) {
    // A saved answer can show just the range start. Keep a pending date edit intact.
    const { date } = row.cells;
    const { when } = target.values;
    return when?.startsWith(`${date}..`) ? when : date;
  }
  return field in row.cells ? row.cells[field] : target.values[field];
}

export function mergeWorkRows(
  primaryRow: TableRow, secondaryRow: TableRow, primary: string, secondary: string,
  targets: Targets, manual: boolean,
): WorkRow {
  const cells = { ...primaryRow.cells };
  for (const [key, cell] of Object.entries(secondaryRow.cells)) {
    if (!present(cells[key])) cells[key] = cell;
  }
  // A primary title cannot confer confirmation on unreviewed secondary fields.
  if (secondaryRow.cells.confirmed === false) cells.confirmed = false;
  const first = targets[primary], second = targets[secondary];
  const fields: Record<string, string> = {};
  for (const field of new Set([...first.fields, ...second.fields])) {
    const fallback = !present(value(primaryRow, first, field)) && present(value(secondaryRow, second, field));
    fields[field] = !first.fields.includes(field) || (fallback && second.fields.includes(field))
      ? secondary : primary;
  }
  return {
    cells,
    citeIds: [...new Set([...primaryRow.citeIds, ...secondaryRow.citeIds])],
    work: { primary, secondary, manual, fields },
  };
}

type Source = { id: string; row: TableRow; target: EditTarget };

function title(target: EditTarget) {
  const text = target.title.trim().toLowerCase().replace(/\s+/g, " ");
  return target.kind === "shipped" ? text.replace(/^shipped /, "") : text;
}

function compatible(a: TableCell | undefined, b: TableCell | undefined) {
  return !present(a) || !present(b) || a === b;
}

function automatic(task: Source, release: Source) {
  const a = task.target, b = release.target;
  if (a.kind !== "item" || b.kind !== "shipped" || a.merge || b.merge ||
      !a.note?.trim() || a.note !== b.note || !a.quote?.trim() || a.quote !== b.quote ||
      !title(a) || title(a) !== title(b) || value(task.row, a, "status") !== "done") return false;

  for (const field of new Set(["when", ...Object.keys(a.values), ...Object.keys(b.values)])) {
    if (!compatible(value(task.row, a, field), value(release.row, b, field))) return false;
  }
  return Object.entries(task.row.cells).every(([key, cell]) =>
    key === "title" || key === "date" || compatible(cell, release.row.cells[key]));
}

function reviewed(first: Source, second: Source) {
  const a = first.target.merge, b = second.target.merge;
  return a && b && a.primary === first.id && a.secondary === second.id &&
    a.primary === b.primary && a.secondary === b.secondary && a.batch === b.batch;
}

export function groupWork(view: AnswerView, bundle: Bundle, targets: Targets):
  Omit<AnswerView, "rows"> & { rows: WorkRow[] } {
  const sources = view.rows.map(row => {
    const id = singleFact(row.citeIds, bundle);
    return id && targets[id] ? { id, row, target: targets[id] } : null;
  });

  // Require a unique partner in both directions, independent of display order.
  const partners = new Map<Source, Source | null>();
  for (const first of sources) {
    if (!first || (!first.target.merge && first.target.kind !== "item")) continue;
    for (const second of sources) {
      if (!second || first.id === second.id) continue;
      if (!reviewed(first, second) && !automatic(first, second)) continue;
      partners.set(first, partners.has(first) ? null : second);
      partners.set(second, partners.has(second) ? null : first);
    }
  }

  const rows: WorkRow[] = [];
  const consumed = new Set<Source>();
  sources.forEach((source, index) => {
    if (source && consumed.has(source)) return;
    const partner = source && partners.get(source);
    if (!source || !partner || partners.get(partner) !== source) {
      rows.push(view.rows[index]);
      return;
    }
    consumed.add(partner);
    const merge = source.target.merge;
    const primary = merge ? merge.primary === source.id : source.target.kind === "item";
    const [a, b] = primary ? [source, partner] : [partner, source];
    rows.push(mergeWorkRows(a.row, b.row, a.id, b.id, targets, !!merge));
  });
  return { ...view, rows };
}

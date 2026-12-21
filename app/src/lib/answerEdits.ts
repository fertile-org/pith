import type { AnswerView } from "./answerView";
import type { Bundle, EditTarget, Followup, Targets } from "./commands";

export function singleFact(cites: string[], bundle: Bundle): string | null {
  const ids = new Set<string>();
  for (const cite of cites) {
    const item = bundle.items.find(i => i.id === cite);
    if (!item || !["row", "fact"].includes(item.kind) || item.facts.length !== 1) return null;
    ids.add(item.facts[0]);
  }
  return ids.size === 1 ? [...ids][0] : null;
}

export function statuses(target: EditTarget) {
  return target.kind === "idea" ? ["open", "parked", "done"] :
    ["open", "in_progress", "blocked", "done", "dropped"];
}

export function previewChange(result: Followup, targets: Targets) {
  if (result.action === "ask") return null;
  if (result.action === "clarify") throw new Error(result.message || "Which row should change?");
  const target = targets[result.id];
  if (!target || !result.edits || typeof result.edits !== "object" || !Object.keys(result.edits).length)
    throw new Error("Name one row and the fields to change.");
  for (const [key, value] of Object.entries(result.edits)) {
    if (!target.fields.includes(key) || typeof value !== "string" || !value.trim() ||
        (key === "status" && !statuses(target).includes(value)) ||
        (["when", "due"].includes(key) && !/^\d{4}-\d{2}-\d{2}$/.test(value)))
      throw new Error("I couldn't match all changes to editable fields. Please rephrase.");
  }
  return { id: result.id, target, edits: result.edits };
}

export type CellChanges = Record<string, Record<string, string>>;

export function mergeChanges(...groups: (CellChanges | undefined)[]): CellChanges {
  const merged: CellChanges = {};
  for (const group of groups) {
    for (const [id, fields] of Object.entries(group ?? {})) {
      merged[id] = { ...merged[id], ...fields };
    }
  }
  return merged;
}

export function countChanges(changes: CellChanges) {
  return Object.values(changes).reduce((total, fields) => total + Object.keys(fields).length, 0);
}

// Keep the cited snapshot intact. The table, board and exports share this view.
export function withChanges(view: AnswerView, bundle: Bundle, changes: CellChanges) {
  if (!Object.keys(changes).length) return view;
  const rows = view.rows.map(row => {
    const id = singleFact(row.citeIds, bundle);
    if (!id || !changes[id]) return row;
    const cells = { ...row.cells };
    for (const [field, value] of Object.entries(changes[id])) {
      if (field in cells) cells[field] = value;
      if (field === "when" && "date" in cells) cells.date = value;
    }
    return { ...row, cells };
  });
  return { ...view, rows };
}

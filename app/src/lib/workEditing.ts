import { singleFact, withChanges, type CellChanges } from "./answerEdits";
import type { AnswerView } from "./answerView";
import type { Bundle, Edits, Targets } from "./commands";
import type { WorkRow } from "./workGroups";

export type Candidate = { id: string; row: WorkRow };

export function mergeCandidates(rows: WorkRow[], bundle: Bundle, targets: Targets): Candidate[] {
  const choices = new Map<string, Candidate>();
  for (const row of rows) {
    const id = singleFact(row.citeIds, bundle);
    if (!id || row.work || !targets[id] || targets[id].merge || !["item", "shipped"].includes(targets[id].kind)) continue;
    if (!choices.has(id)) choices.set(id, { id, row });
  }
  return [...choices.values()];
}

// A saved chat may predate structured release fields. Use live fact values for
// direct citations, leaving computed state rows and their derived dates alone.
export function liveWorkView(view: AnswerView, bundle: Bundle, targets: Targets, changes: CellChanges) {
  const direct = new Set(bundle.items.filter(item => item.kind === "fact").map(item => item.id));
  const base = withChanges(view, bundle, changes);
  return { ...base, rows: base.rows.map(row => {
    if (row.citeIds.length !== 1) return row;
    const id = row.citeIds[0];
    const target = targets[id];
    if (!direct.has(id) || !target || !["item", "shipped"].includes(target.kind)) return row;
    const cells = { ...row.cells };
    for (const field of target.fields) {
      const value = target.values[field];
      if (base.columns.some(col => col.key === field)) cells[field] = value ?? null;
      if (field === "when" && "date" in cells && value) cells.date = value.split("..")[0];
    }
    return { ...row, cells };
  }) };
}

// Present one conversational target per visible work row. The connector
// never chooses which underlying source to write for a merged field.
export function conversationTargets(rows: WorkRow[], targets: Targets): Targets {
  const visible = { ...targets };
  for (const { work } of rows) {
    if (!work) continue;
    const values: Edits = {};
    for (const [field, id] of Object.entries(work.fields)) {
      const value = targets[id].values[field];
      if (value) values[field] = value;
    }
    visible[work.primary] = { ...targets[work.primary], fields: Object.keys(work.fields), values };
    delete visible[work.secondary];
  }
  return visible;
}

export function routeEdits(rows: WorkRow[], id: string, edits: Edits): CellChanges {
  const work = rows.find(row => row.work?.primary === id)?.work;
  if (!work) return { [id]: edits };
  const changes: CellChanges = {};
  for (const [field, value] of Object.entries(edits)) {
    const source = work.fields[field];
    if (source) (changes[source] ??= {})[field] = value;
  }
  return changes;
}

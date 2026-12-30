import { expect, it } from "vitest";
import { singleFact, previewChange, mergeChanges, withChanges, countChanges } from "./answerEdits";
import { buildAnswerView, answerToCsv } from "./answerView";
import type { Bundle } from "./commands";

const targets = { f_1: { title: "shipped Harbor voucher UI", kind: "shipped",
  fields: ["project", "status", "when"], values: {}, version: "v1" } };
const bundle: Bundle = { truncated: null, items: [
  { id: "f_1", kind: "fact", text: "shipped Harbor voucher UI", date: null, quote: null,
    confirmed: true, facts: ["f_1"], fields: { title: "shipped Harbor voucher UI", project: null, status: null } },
  { id: "row:many", kind: "row", text: "Combined", date: null, quote: null,
    confirmed: true, facts: ["f_1", "f_2"] },
] };

it("only enables edits for unambiguous citations", () => {
  expect(singleFact(["f_1"], bundle)).toBe("f_1");
  expect(singleFact(["row:many"], bundle)).toBeNull();
  expect(singleFact(["f_1", "unknown"], bundle)).toBeNull();
  expect(singleFact([], bundle)).toBeNull();
});

it("shows missing project and status cells for a shipped fact", () => {
  const view = buildAnswerView({ summary: "", claims: [{ text: "", cites: ["f_1"] }] }, bundle);
  expect(view.columns.map(c => c.key)).toEqual(["title", "project", "status", "date", "confirmed"]);
});

it("previews a single supported correction and rejects partial or unrelated edits", () => {
  const edits = { project: "Harbor", status: "done" };
  const result = { action: "edit" as const, id: "f_1", edits };
  expect(previewChange(result, targets)).toEqual({ id: "f_1", target: targets.f_1, edits });
  expect(previewChange({ action: "ask" }, targets)).toBeNull();
  expect(() => previewChange({ action: "clarify", message: "Which task?" }, targets)).toThrow("Which task?");
  expect(() => previewChange({ ...result, id: "other" }, targets)).toThrow();
  expect(() => previewChange({ ...result, edits: { ...edits, owner: "Alex" } }, targets)).toThrow();
  expect(() => previewChange({ ...result, edits: { status: "parked" } }, targets)).toThrow();
});

it("retains all citations in explicit column tables so mixed rows stay read-only", () => {
  const view = buildAnswerView({ summary: "", claims: [], data: {
    columns: ["title"], rows: [{ title: "First", cite: "f_1" }, { title: "Both", id: "f_1", cites: ["row:many"] }],
  } }, bundle);
  expect(singleFact(view.rows[0].citeIds, bundle)).toBe("f_1");
  expect(singleFact(view.rows[1].citeIds, bundle)).toBeNull();
});

it("combines pending fields without mutating a saved answer and exports the latest cells", () => {
  const original = buildAnswerView({ summary: "", claims: [{ text: "", cites: ["f_1", "row:many"] }] }, bundle);
  const saved = { f_1: { status: "open" } };
  const pending = mergeChanges(saved, { f_1: { status: "done" } }, {
    f_1: { project: "Harbor", when: "2026-12-19" }, f_2: { status: "blocked" },
  });
  expect(countChanges(pending)).toBe(4);
  const view = withChanges(original, bundle, pending);
  expect(view.rows[0].cells).toMatchObject({ project: "Harbor", status: "done", date: "2026-12-19" });
  expect(view.rows[1]).toBe(original.rows[1]);
  expect(answerToCsv(view)).toContain("2026-12-19");
  expect(original.rows[0].cells.status).toBeNull();
  expect(withChanges(original, bundle, saved).rows[0].cells.status).toBe("open");
});

import { expect, it } from "vitest";
import { singleFact, previewChange } from "./answerEdits";
import { buildAnswerView } from "./answerView";
import type { Bundle } from "./commands";

const targets = { f_1: { title: "shipped Topup voucher UI", kind: "shipped",
  fields: ["project", "status", "when"], values: {}, version: "v1" } };
const bundle: Bundle = { truncated: null, items: [
  { id: "f_1", kind: "fact", text: "shipped Topup voucher UI", date: null, quote: null,
    confirmed: true, facts: ["f_1"], fields: { title: "shipped Topup voucher UI", project: null, status: null } },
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
  const edits = { project: "Topup", status: "done" };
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

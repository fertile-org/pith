import { expect, it } from "vitest";
import { buildAnswerView } from "./answerView";
import { groupWork } from "./workGroups";
import { conversationTargets, liveWorkView, mergeCandidates, routeEdits } from "./workEditing";
import type { Bundle, Targets } from "./commands";

function sample() {
  const note = "n_1";
  const quote = "This week Khoa completed:\n- Harbor voucher UI, released";
  const date = "2026-12-14";
  const when = date + "..2026-12-20";
  const title = "Harbor voucher UI";
  const targets: Targets = {
    f_task: { version: "1", kind: "item", note, quote, title, fields: ["owner", "status", "project", "when"],
      values: { when, owner: "Khoa", status: "done" } },
    f_ship: { version: "2", kind: "shipped", note, quote, title: "shipped " + title, fields: ["status", "project", "when"],
      values: { when, status: "done", project: "Harbor" } },
  };
  const bundle: Bundle = { truncated: null, items: Object.entries(targets).map(([id, t]) => ({
    id, kind: "fact", quote, date, facts: [id], text: t.title, confirmed: true,
    fields: id === "f_task" ? { title, owner: "Khoa", status: "done", project: null } : undefined,
  })) };
  const original = buildAnswerView({ summary: "", claims: [{ text: title, cites: ["f_ship", "f_task"] }] }, bundle);
  const view = () => groupWork(liveWorkView(original, bundle, targets, {}), bundle, targets);
  return { view, targets, bundle };
}

it("groups an old release row using live values and routes chat edits to the contributing sources", () => {
  const { view, targets, bundle } = sample();
  const { rows } = view();
  expect(rows).toHaveLength(1);
  expect(rows[0].cells).toMatchObject({ title: "Harbor voucher UI", status: "done", project: "Harbor", owner: "Khoa" });
  expect(mergeCandidates(rows, bundle, targets)).toHaveLength(0);
  const chat = conversationTargets(rows, targets);
  expect(Object.keys(chat)).toEqual(["f_task"]);
  expect(chat.f_task.values).toMatchObject({ owner: "Khoa", project: "Harbor" });
  expect(routeEdits(rows, "f_task", { owner: "Alex", project: "UI" })).toEqual({
    f_task: { owner: "Alex" }, f_ship: { project: "UI" },
  });
});

it("keeps conflicts separate until a reviewed pair is loaded and offers both rows again after undo", () => {
  const { view, targets, bundle } = sample();
  targets.f_task.values.project = "Payments";
  const choices = () => mergeCandidates(view().rows, bundle, targets);
  expect(choices()).toHaveLength(2);
  targets.f_ship.merge = targets.f_task.merge = { primary: "f_ship", secondary: "f_task", batch: "b" };
  expect(view().rows).toHaveLength(1);
  expect(view().rows[0].cells.project).toBe("Harbor");
  expect(view().rows[0].work?.fields.owner).toBe("f_task");
  targets.f_ship.merge = targets.f_task.merge = null;
  expect(choices()).toHaveLength(2);
});

it("removes obsolete values in a saved chat after undo clears a source field", () => {
  const { bundle, targets } = sample();
  const original = buildAnswerView({ summary: "", claims: [{ text: "Task", cites: ["f_task"] }] }, bundle);
  const live = liveWorkView(original, bundle, targets, { f_task: { project: "Obsolete" } });
  expect(live.rows[0].cells.project).toBeNull();
});

it("preserves an unconfirmed source when a reviewed pair uses the confirmed title", () => {
  const { targets, bundle } = sample();
  bundle.items[1].confirmed = false;
  targets.f_ship.merge = targets.f_task.merge = { primary: "f_task", secondary: "f_ship", batch: "b" };
  const original = buildAnswerView({ summary: "", claims: [{ text: "", cites: ["f_task", "f_ship"] }] }, bundle);
  const grouped = groupWork(original, bundle, targets);
  expect(grouped.rows[0].cells.confirmed).toBe(false);
});

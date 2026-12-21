import { describe, expect, it } from "vitest";
import { answerToCsv, buildAnswerView } from "./answerView";
import type { Bundle, Targets } from "./commands";
import { groupWork, mergeWorkRows } from "./workGroups";

function example(ids = ["release", "task"]) {
  const targets: Targets = {};
  const items = ids.map(id => {
    const task = id === "task";
    const title = task ? "Search UI" : "shipped Search  ui";
    const values: Record<string, string> = task ? { status: "done", owner: "Sam" } : { project: "App" };
    targets[id] = {
      version: id, kind: task ? "item" : "shipped", title,
      note: "n_1", quote: "Finished and shipped Search UI",
      fields: ["status", "project", "when", ...(task ? ["owner"] : [])],
      values: { ...values, when: "2026-12-21" },
    };
    return {
      id: "row:" + id, kind: "row", text: title, facts: [id], confirmed: true,
      quote: null, date: "2026-12-21", fields: { title, ...values },
    };
  });
  const bundle: Bundle = { items, truncated: null };
  const view = buildAnswerView({
    summary: "", suggested_view: "table",
    claims: [{ text: "Completed", cites: items.map(i => i.id) }],
  }, bundle);
  return { view, bundle, targets, group: () => groupWork(view, bundle, targets) };
}

describe("groupWork", () => {
  it("keeps the task, both citations and each editable field's source in one exportable row", () => {
    const { view, group } = example();
    const grouped = group();
    expect(grouped.rows).toHaveLength(1);
    expect(grouped.rows[0]).toMatchObject({
      citeIds: ["row:task", "row:release"],
      cells: { title: "Search UI", project: "App", owner: "Sam" },
      work: { primary: "task", secondary: "release", manual: false,
        fields: { status: "task", project: "release", when: "task", owner: "task" } },
    });
    expect(answerToCsv(grouped)?.trim().split("\n")).toHaveLength(2);
    expect(view.rows).toHaveLength(2);
  });

  it.each([{ note: "other" }, { quote: "other" }, { title: "Other" }, { kind: "idea" }])(
    "leaves unrelated sources separate for %o", difference => {
      const { targets, group } = example();
      Object.assign(targets.release, difference);
      expect(group().rows).toHaveLength(2);
    });

  it("requires evidence, live targets and a unique match on both sides", () => {
    const { targets, group } = example();
    targets.task.quote = targets.release.quote = " ";
    expect(group().rows).toHaveLength(2);
    const missing = example();
    delete missing.targets.release;
    expect(missing.group().rows).toHaveLength(2);
    expect(example(["task", "release", "another"]).group().rows).toHaveLength(3);
    const multi = example();
    multi.bundle.items[0].facts.push("another");
    expect(multi.group().rows).toHaveLength(2);
  });

  it("compares full date ranges even when both cells show the same start", () => {
    const { targets, group } = example();
    targets.task.values.when = "2026-12-21..2026-12-23";
    expect(group().rows).toHaveLength(2);
    targets.release.values.when = targets.task.values.when;
    expect(group().rows).toHaveLength(1);
  });

  it("checks hidden fields and pending edits to the task status", () => {
    const { view, targets, group } = example();
    delete view.rows[0].cells.project;
    delete view.rows[1].cells.project;
    targets.task.values.project = "Other";
    expect(group().rows).toHaveLength(2);
    targets.task.values.project = "App";
    expect(group().rows).toHaveLength(1);
    view.rows[1].cells.status = "open";
    expect(group().rows).toHaveLength(2);
  });

  it.each(["project", "date", "status", "details"])("respects current %s conflicts", key => {
    const { view, group } = example();
    view.rows[0].cells[key] = "one";
    view.rows[1].cells[key] = "two";
    expect(group().rows).toHaveLength(2);
  });

  it("honours a reviewed pair over automatic matches and uses the same preview", () => {
    const { targets, view, group } = example(["release", "task", "another"]);
    targets.release.merge = { primary: "release", secondary: "task", batch: "b" };
    targets.task.merge = { ...targets.release.merge, batch: "older" };
    expect(group().rows).toHaveLength(3);
    targets.task.merge = targets.release.merge;
    expect(group().rows[0].work?.primary).toBe("release");
    view.rows[1].cells.project = "Other";
    const preview = mergeWorkRows(view.rows[0], view.rows[1], "release", "task", targets, true);
    expect(group().rows).toEqual([preview, view.rows[2]]);
    expect(preview.cells.project).toBe("App");
    expect(preview.work?.fields).toEqual({ project: "release", when: "release", status: "task", owner: "task" });
  });
});

import { describe, expect, it } from "vitest";
import {
  buildAnswerView,
  presentClaim,
  resolveFactId,
  type AnswerView,
} from "./answerView";
import type { Answer, Bundle } from "./commands";

const emptyBundle: Bundle = { items: [], truncated: null };

describe("buildAnswerView", () => {
  it("builds a table from fixture-like data.items", () => {
    const answer: Answer = {
      summary: "Two open items.",
      claims: [
        { text: "ABC-1540 is in progress.", cites: ["row:item/abc-1540"] },
      ],
      suggested_view: "state/items",
      data: {
        items: [
          {
            id: "row:item/abc-1540",
            title: "ABC-1540",
            status: "in_progress",
            since: "2026-12-10",
            confirmed: false,
          },
          {
            id: "row:item/review-pr",
            title: "Review PR",
            status: "open",
            since: "2026-12-08",
            confirmed: false,
          },
        ],
      },
    };
    const view = buildAnswerView(answer, emptyBundle);
    expect(view.kind).toBe("table");
    expect(view.rows).toHaveLength(2);
    expect(view.columns.map((c) => c.key)).toContain("title");
    expect(view.columns.map((c) => c.key)).toContain("status");
    expect(view.rows[0]?.cells.title).toBe("ABC-1540");
    expect(view.claims).toHaveLength(1);
  });

  it("synthesizes a table from empty data + row: cites and Bundle items", () => {
    const answer: Answer = {
      summary: "Your todos.",
      claims: [
        {
          text: "Email Alex about staging access: open.",
          cites: ["row:item/email-alex"],
        },
        {
          text: "Finish Q4 report: open.",
          cites: ["row:item/finish-q4"],
        },
      ],
      suggested_view: "state/items",
      data: {},
    };
    const bundle: Bundle = {
      items: [
        {
          id: "row:item/email-alex",
          kind: "row",
          text: "Email Alex about staging access — status open",
          quote: null,
          date: "2026-12-01",
          confirmed: false,
          facts: ["f_email"],
        },
        {
          id: "row:item/finish-q4",
          kind: "row",
          text: "Finish Q4 report — status open",
          quote: null,
          date: "2026-12-02",
          confirmed: false,
          facts: ["f_q4"],
        },
      ],
      truncated: null,
    };
    const view = buildAnswerView(answer, bundle);
    expect(view.kind).toBe("table");
    expect(view.rows).toHaveLength(2);
    expect(view.rows[0]?.cells.title).toContain("Email Alex");
    expect(view.rows[0]?.cells.status).toBe("open");
    expect(view.rows[0]?.citeIds).toEqual(["row:item/email-alex"]);
  });

  it("falls back to text when data is invalid / non-object", () => {
    const cases: unknown[] = [null, "oops", 42, true, ["not", "rows"]];
    for (const data of cases) {
      const answer: Answer = {
        summary: "Nothing structured.",
        claims: [{ text: "A claim.", cites: ["f_x"] }],
        suggested_view: "state/items",
        data,
      };
      const view: AnswerView = buildAnswerView(answer, emptyBundle);
      expect(view.kind).toBe("text");
      expect(view.summary).toBe("Nothing structured.");
      expect(view.rows).toHaveLength(0);
      expect(view.claims).toHaveLength(1);
    }
  });

  it("honors suggested_view text by skipping structured view", () => {
    const answer: Answer = {
      summary: "Just text.",
      claims: [],
      suggested_view: "text",
      data: { items: [{ title: "Hidden" }] },
    };
    expect(buildAnswerView(answer, emptyBundle).kind).toBe("text");
  });

  it("prefers board when suggested_view contains board and status columns exist", () => {
    const answer: Answer = {
      summary: "Board.",
      claims: [],
      suggested_view: "board",
      data: {
        items: [
          { person: "Alex", status: "open", title: "Auth" },
          { person: "Lan", status: "done", title: "Cleanup" },
        ],
      },
    };
    expect(buildAnswerView(answer, emptyBundle).kind).toBe("board");
  });
});

describe("presentClaim", () => {
  it("marks unsupported claims as struck with no source and no cites", () => {
    const p = presentClaim({
      text: "Jordan unblocks Friday.",
      cites: ["f_fake"],
      flag: "unsupported",
    });
    expect(p.struck).toBe(true);
    expect(p.showNoSource).toBe(true);
    expect(p.citeIds).toEqual([]);
    expect(p.warnUnconfirmed).toBe(false);
  });

  it("shows unconfirmed warn without striking", () => {
    const p = presentClaim({
      text: "Alex owns ABC-221.",
      cites: ["f_k21P"],
      flag: "unconfirmed",
    });
    expect(p.struck).toBe(false);
    expect(p.warnUnconfirmed).toBe(true);
    expect(p.citeIds).toEqual(["f_k21P"]);
  });
});

describe("resolveFactId", () => {
  it("returns f_* cites directly and BundleItem.facts for rows", () => {
    const bundle: Bundle = {
      items: [
        {
          id: "row:item/x",
          kind: "row",
          text: "x",
          quote: null,
          date: null,
          confirmed: true,
          facts: ["f_abc", "f_def"],
        },
      ],
      truncated: null,
    };
    expect(resolveFactId("f_direct", bundle)).toBe("f_direct");
    expect(resolveFactId("row:item/x", bundle)).toBe("f_abc");
    expect(resolveFactId("row:missing", bundle)).toBeNull();
  });
});

it("keeps structured task fields separate from the title and citation", () => {
  const view = buildAnswerView({ summary: "", claims: [{ text: "Cleanup", cites: ["f_1"] }] }, {
    items: [{ id: "f_1", kind: "fact", text: "item create Cleanup to Khoa status done project Harbor",
      confirmed: true, date: null, quote: null, facts: ["f_1"],
      fields: { title: "Cleanup", owner: "Khoa", project: "Harbor", status: "done" } }],
    truncated: null,
  });
  expect(view.rows[0]?.cells).toMatchObject({ title: "Cleanup", owner: "Khoa", project: "Harbor", status: "done" });
  expect(view.rows[0]?.citeIds).toEqual(["f_1"]);
  expect(view.columns.map(c => c.key)).toContain("owner");
});

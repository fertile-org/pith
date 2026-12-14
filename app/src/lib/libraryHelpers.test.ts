import { describe, expect, it } from "vitest";
import {
  clientNoteIdFromCite,
  linkedFactsForCite,
  renderMarkdown,
  resolveKbPath,
  statusChip,
} from "./libraryHelpers";
import type { Bundle } from "./commands";

describe("statusChip", () => {
  it("labels each filing status", () => {
    expect(statusChip({ kind: "queued" }).label).toBe("queued");
    expect(statusChip({ kind: "failed" }).label).toBe("failed");
    expect(statusChip({ kind: "needs_yes_no" }).label).toBe("needs a yes-no");
    expect(statusChip({ kind: "filed", fact_count: 3 }).label).toBe("filed · 3 facts");
  });
});

describe("cite helpers", () => {
  const bundle: Bundle = {
    items: [
      {
        id: "n_20261212_abc",
        kind: "note",
        text: "hello",
        quote: null,
        date: null,
        confirmed: true,
        facts: [],
      },
      {
        id: "row:item/x",
        kind: "row",
        text: "item",
        quote: null,
        date: null,
        confirmed: true,
        facts: ["f_one"],
      },
    ],
    truncated: null,
  };

  it("returns note ids from n_ cites and note bundle items", () => {
    expect(clientNoteIdFromCite("n_20261212_abc", bundle)).toBe("n_20261212_abc");
    expect(clientNoteIdFromCite("row:item/x", bundle)).toBeNull();
    expect(linkedFactsForCite("row:item/x", bundle)).toEqual(["f_one"]);
  });
});

describe("renderMarkdown", () => {
  it("renders headings, lists, bold, code, and relative links", () => {
    const html = renderMarkdown(
      "# Title\n\n- one\n- two\n\n**bold** and `code`\n\n[Alex](state/people/alex.md)\n",
    );
    expect(html).toContain("<h1>Title</h1>");
    expect(html).toContain("<li>one</li>");
    expect(html).toContain("<strong>bold</strong>");
    expect(html).toContain("<code>code</code>");
    expect(html).toContain('data-md-path="state/people/alex.md"');
  });
});

describe("resolveKbPath", () => {
  it("resolves relative paths against the current page", () => {
    expect(resolveKbPath("state/people/alex.md", "../../inbox/d/2026-12-12.md")).toBe(
      "inbox/d/2026-12-12.md",
    );
    expect(resolveKbPath("state/decisions.md", "people/alex.md")).toBe("state/people/alex.md");
    expect(resolveKbPath("index.md", "https://example.com")).toBeNull();
  });
});

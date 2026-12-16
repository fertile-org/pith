import { describe, expect, it } from "vitest";
import type { ConnectorInfo, Readiness } from "./commands";
import { filterCounts, matchesFilter, readinessTone, usable } from "./connectorsView";

function info(id: string, readiness: Readiness): ConnectorInfo {
  return {
    id,
    display_name: id,
    readiness,
    version: null,
    binary_path: null,
    docs_url: null,
    sign_in_command: null,
    selected: false,
  };
}

describe("connector list view", () => {
  const list = [
    info("claude-code", "ready"),
    info("codex", "found_not_signed_in"),
    info("cursor", "not_on_path"),
    info("copilot", "found"),
  ];

  it("treats ready and unchecked-installed as usable", () => {
    expect(list.map(usable)).toEqual([true, false, false, true]);
  });

  it("filters and counts", () => {
    expect(list.filter((c) => matchesFilter(c, "attention")).map((c) => c.id)).toEqual([
      "codex",
      "cursor",
    ]);
    expect(filterCounts(list)).toEqual({ all: 4, ready: 2, attention: 2 });
  });

  it("tones readiness", () => {
    expect(readinessTone("ready")).toBe("success");
    expect(readinessTone("found")).toBe("muted");
    expect(readinessTone("not_on_path")).toBe("warning");
    expect(readinessTone("found_not_signed_in")).toBe("warning");
  });
});

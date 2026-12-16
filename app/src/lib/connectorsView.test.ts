import { describe, expect, it } from "vitest";
import type { ConnectorInfo, Readiness } from "./commands";
import { chipView, filterCounts, matchesFilter, readinessTone, usable } from "./connectorsView";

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

describe("topbar chip", () => {
  const base = { connector: "ready" as const, connector_name: "Claude Code", worker_error: null };

  it("shows a static ready chip", () => {
    expect(chipView(base)).toEqual({ tone: "ok", text: "Claude Code ready", href: null, title: null });
  });

  it("links to Settings when the connector needs attention", () => {
    expect(chipView({ ...base, connector: "not_found" })).toMatchObject({
      tone: "warn",
      text: "Claude Code: not installed · Fix",
      href: "#settings",
    });
    expect(chipView({ ...base, connector: "signed_out" }).text).toBe("Claude Code: not signed in · Fix");
    expect(chipView({ ...base, connector: "unsupported" }).text).toBe("Claude Code: unsupported · Fix");
  });

  it("keeps the raw worker error out of the text", () => {
    const err = "model unavailable: spawn claude ENOENT";
    const chip = chipView({ ...base, worker_error: err });
    expect(chip.text).toBe("Filing stopped · Fix");
    expect(chip.text).not.toContain("model unavailable");
    expect(chip.title).toBe(err);
    expect(chip.href).toBe("#settings");
  });

  it("does not warn before the first probe finishes", () => {
    expect(chipView({ connector: "not_found", connector_name: "", worker_error: null })).toEqual({
      tone: "idle",
      text: "Checking model…",
      href: null,
      title: null,
    });
  });
});

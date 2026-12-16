import type { ConnectorInfo, Readiness } from "./commands";

export type ConnectorFilter = "all" | "ready" | "attention";

export const READINESS_LABEL: Record<Readiness, string> = {
  ready: "Ready",
  found_not_signed_in: "Found, not signed in",
  not_on_path: "Not on your PATH",
  found: "Installed",
};

/** Tone class suffix for a readiness (matches the design's tone-* colours). */
export function readinessTone(r: Readiness): "success" | "muted" | "warning" {
  if (r === "ready") return "success";
  if (r === "found") return "muted";
  return "warning";
}

/** A connector Pith could run right now: ready, or installed with sign-in unchecked. */
export function usable(c: ConnectorInfo): boolean {
  return c.readiness === "ready" || c.readiness === "found";
}

export function matchesFilter(c: ConnectorInfo, filter: ConnectorFilter): boolean {
  if (filter === "ready") return usable(c);
  if (filter === "attention") return !usable(c);
  return true;
}

export function filterCounts(list: ConnectorInfo[]): Record<ConnectorFilter, number> {
  return {
    all: list.length,
    ready: list.filter((c) => matchesFilter(c, "ready")).length,
    attention: list.filter((c) => matchesFilter(c, "attention")).length,
  };
}

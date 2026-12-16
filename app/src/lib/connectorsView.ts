import type { ConnectorInfo, Readiness, Status } from "./commands";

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

export type ChipView = {
  tone: "ok" | "warn" | "idle";
  text: string;
  /** Set when the chip should link to Settings. */
  href: string | null;
  /** Full error text for the hover title; never shown inline. */
  title: string | null;
};

const CHIP_LABEL: Record<Exclude<Status["connector"], "ready">, string> = {
  not_found: "not installed",
  signed_out: "not signed in",
  unsupported: "unsupported",
};

/** What the topbar model chip shows. Raw worker errors only ever go in `title`. */
export function chipView(status: Pick<Status, "connector" | "connector_name" | "worker_error">): ChipView {
  // The name is set by the same probe as `connector`; empty means no probe has finished yet.
  if (!status.connector_name) {
    return { tone: "idle", text: "Checking model…", href: null, title: null };
  }
  const name = status.connector_name;
  if (status.connector !== "ready") {
    return {
      tone: "warn",
      text: `${name}: ${CHIP_LABEL[status.connector]} · Fix`,
      href: "#settings",
      title: status.worker_error,
    };
  }
  if (status.worker_error) {
    return { tone: "warn", text: "Filing stopped · Fix", href: "#settings", title: status.worker_error };
  }
  return { tone: "ok", text: `${name} ready`, href: null, title: null };
}

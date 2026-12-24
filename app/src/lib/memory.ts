import type { IdentityImpact } from "./commands";

export function partition(ids: string[], picked: string[]) {
  const chosen = new Set(picked)
  if (picked.some(id => !ids.includes(id))) throw Error("Refresh this question")
  return {confirm:ids.filter(id => chosen.has(id)), reject:ids.filter(id => !chosen.has(id))}
}

export function errorMessage(err: unknown) {
  return err instanceof Error ? err.message : typeof err === "string" ? err : "Something went wrong";
}

export function needsRefresh(message: string) {
  return /refresh required|reload|is gone/i.test(message);
}

export function identityChanges(impact: IdentityImpact, name: (id: string) => string = (id) => id) {
  const project = (id: string | null) => id ? name(id) : "none";
  const due = (when: IdentityImpact["due_before"]) =>
    typeof when === "string" ? when : when ? `${when.from} to ${when.to}` : "none";
  return [
    `Aliases added: ${impact.aliases_added.join(", ") || "none"}`,
    `Aliases removed: ${(impact.aliases_removed ?? []).join(", ") || "none"}`,
    `Status: ${impact.status_before ?? "none"} → ${impact.status_after ?? "none"}`,
    `Project: ${project(impact.project_before)} → ${project(impact.project_after)}`,
    `Due: ${due(impact.due_before)} → ${due(impact.due_after)}`,
    `Affected facts: ${impact.affected_facts.length}`,
    `Affected relationships: ${impact.affected_relationships.length}`,
  ];
}

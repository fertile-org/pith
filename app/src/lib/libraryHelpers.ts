import type { Bundle, NoteStatus, SearchHit } from "./commands";
import { findBundleItem } from "./answerView";

export function statusChip(status: NoteStatus): { label: string; tone: "ok" | "warn" | "danger" | "info" } {
  switch (status.kind) {
    case "queued":
      return { label: "queued", tone: "info" };
    case "failed":
      return { label: "failed", tone: "danger" };
    case "needs_yes_no":
      return { label: "needs a yes-no", tone: "warn" };
    case "filed":
      return { label: `filed · ${status.fact_count} facts`, tone: "ok" };
  }
}

export function formatNoteTime(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return d.toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit", hour12: false });
}

/** Prefer a note hit; otherwise return the first fact hit id for resolve. */
export function noteIdFromSearchHit(hit: SearchHit): string | null {
  if (hit.kind === "note" || hit.kind === "unfiled") return hit.id;
  if (hit.kind === "fact" && hit.id.startsWith("f_")) return null;
  if (hit.id.startsWith("n_")) return hit.id;
  return null;
}

/**
 * Best-effort client resolve before calling the bridge.
 * Returns a note id when the cite is already a note, else null.
 */
export function clientNoteIdFromCite(citeId: string, bundle: Bundle | null): string | null {
  if (citeId.startsWith("n_")) return citeId;
  if (!bundle) return null;
  const item = findBundleItem(citeId, bundle);
  if (!item) return null;
  if (item.kind === "note" || item.kind === "unfiled") return item.id;
  return null;
}

export function linkedFactsForCite(citeId: string, bundle: Bundle | null): string[] {
  if (!bundle) return [];
  const item = findBundleItem(citeId, bundle);
  return item?.facts ?? [];
}

/** Light Markdown → HTML for state preview (headings, lists, links, bold, code). */
export function renderMarkdown(src: string): string {
  const lines = src.replace(/\r\n/g, "\n").split("\n");
  const out: string[] = [];
  let inUl = false;
  let inOl = false;
  let inCode = false;
  let codeBuf: string[] = [];

  const closeLists = () => {
    if (inUl) {
      out.push("</ul>");
      inUl = false;
    }
    if (inOl) {
      out.push("</ol>");
      inOl = false;
    }
  };

  const inline = (text: string): string => {
    let s = escapeHtml(text);
    s = s.replace(/`([^`]+)`/g, "<code>$1</code>");
    s = s.replace(/\*\*([^*]+)\*\*/g, "<strong>$1</strong>");
    s = s.replace(
      /\[([^\]]+)\]\(([^)]+)\)/g,
      (_m, label: string, href: string) => {
        const safe = href.trim();
        if (/^https?:\/\//i.test(safe)) {
          return `<a href="${escapeAttr(safe)}" target="_blank" rel="noreferrer">${label}</a>`;
        }
        return `<a href="#" data-md-path="${escapeAttr(safe)}">${label}</a>`;
      },
    );
    return s;
  };

  for (const line of lines) {
    if (line.startsWith("```")) {
      if (inCode) {
        out.push(`<pre><code>${escapeHtml(codeBuf.join("\n"))}</code></pre>`);
        codeBuf = [];
        inCode = false;
      } else {
        closeLists();
        inCode = true;
      }
      continue;
    }
    if (inCode) {
      codeBuf.push(line);
      continue;
    }

    const heading = /^(#{1,3})\s+(.+)$/.exec(line);
    if (heading) {
      closeLists();
      const level = heading[1].length;
      out.push(`<h${level}>${inline(heading[2])}</h${level}>`);
      continue;
    }

    const ul = /^[-*]\s+(.+)$/.exec(line);
    if (ul) {
      if (inOl) {
        out.push("</ol>");
        inOl = false;
      }
      if (!inUl) {
        out.push("<ul>");
        inUl = true;
      }
      out.push(`<li>${inline(ul[1])}</li>`);
      continue;
    }

    const ol = /^(\d+)\.\s+(.+)$/.exec(line);
    if (ol) {
      if (inUl) {
        out.push("</ul>");
        inUl = false;
      }
      if (!inOl) {
        out.push("<ol>");
        inOl = true;
      }
      out.push(`<li>${inline(ol[2])}</li>`);
      continue;
    }

    if (line.trim() === "") {
      closeLists();
      continue;
    }

    closeLists();
    out.push(`<p>${inline(line)}</p>`);
  }
  if (inCode) {
    out.push(`<pre><code>${escapeHtml(codeBuf.join("\n"))}</code></pre>`);
  }
  closeLists();
  return out.join("\n");
}

export function escapeHtml(s: string): string {
  return s
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}

function escapeAttr(s: string): string {
  return escapeHtml(s).replace(/'/g, "&#39;");
}

/** Resolve a relative Markdown link against the current KB-relative page path. */
export function resolveKbPath(fromPage: string, href: string): string | null {
  const trimmed = href.trim();
  if (!trimmed || /^https?:\/\//i.test(trimmed) || trimmed.startsWith("#")) return null;
  if (trimmed.startsWith("/")) return trimmed.slice(1);
  const baseParts = fromPage.split("/").slice(0, -1);
  for (const part of trimmed.split("/")) {
    if (part === "" || part === ".") continue;
    if (part === "..") {
      if (baseParts.length === 0) return null;
      baseParts.pop();
      continue;
    }
    baseParts.push(part);
  }
  return baseParts.join("/");
}

/** Extract note id from an inbox markdown path like inbox/device/2026-12-12.md — unknown without note id. */
export function inboxPathLooksLike(path: string): boolean {
  return path.startsWith("inbox/") && path.endsWith(".md");
}

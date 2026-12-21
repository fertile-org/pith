import type { CellChanges } from "./answerEdits";
import type { Answer, Bundle } from "./commands";

export type SessionEntry = {
  question: string;
  changes?: CellChanges;
  corrections?: { message: string; batch: string; title: string; undone?: boolean }[];
  answer: Answer | null;
  bundle: Bundle | null;
  error: string | null;
};

type History = { chats: SessionEntry[][]; current: number; selected: number };

export function restoreHistory(key: string): History & { error: string } {
  const empty: History = { chats: [[]], current: 0, selected: -1 };
  try {
    const raw = localStorage.getItem(key);
    if (!raw) return { ...empty, error: "" };
    const { chats, current, selected }: History = JSON.parse(raw);
    if (!Array.isArray(chats) || !chats[current]) throw new Error();
    for (const chat of chats) {
      if (!Array.isArray(chat)) throw new Error();
      for (const entry of chat) {
        if (typeof entry.question !== "string") throw new Error();
        if (!entry.answer && !entry.error) entry.error = "Ask was interrupted. Retry to get an answer.";
      }
    }
    return { chats, current, selected: chats[current][selected] ? selected : chats[current].length - 1, error: "" };
  } catch {
    return { ...empty, error: "Could not read chat history. This chat will only last until you close Pith." };
  }
}

export function chatContext(entries: SessionEntry[]): string {
  const turns = entries.filter(e => e.answer).slice(-6).map(e => ({
    question: e.question.slice(0, 500),
    summary: e.answer!.summary.slice(0, 800),
  }));
  if (!turns.length) return "";
  return "Use this earlier conversation only to resolve follow-ups. Use retrieved notes for evidence.\n"
    + JSON.stringify(turns) + "\nCurrent question: ";
}

function fold(text: string) {
  return text.toLowerCase().normalize("NFD").replace(/\p{M}/gu, "").replaceAll("đ", "d");
}

function searchable(text: string, turn: number) {
  const display = text.trim().replace(/\s+/g, " ");
  return { display, folded: fold(display), turn };
}

// Build once when the picker opens. Avoid traversing source bundles on each keystroke.
export function indexChats(chats: SessionEntry[][]) {
  return chats.map((chat, index) => {
    const title = searchable(chat[0]?.question || "New chat", 0);
    const messages = chat.flatMap((entry, turn) => {
      const lines = [
        ...(turn ? [entry.question] : []),
        entry.answer?.summary,
        ...(entry.corrections ?? []).map(c => c.message),
      ];
      return lines.filter((line): line is string => !!line).map(line => searchable(line, turn));
    }).reverse();
    return { index, title, messages, turns: chat.length };
  });
}

export function searchChats(index: ReturnType<typeof indexChats>, query: string) {
  const terms = fold(query.trim()).split(/\s+/).filter(Boolean);
  const matches = (text: string) => terms.every(term => text.includes(term));
  const results = [];
  for (const chat of index) {
    const titleMatch = matches(chat.title.folded);
    const hit = titleMatch ? chat.messages[0] : chat.messages.find(line => matches(line.folded));
    if (!titleMatch && !hit) continue;
    const offset = hit && !titleMatch ? Math.max(0, hit.folded.indexOf(terms[0]) - 36) : 0;
    results.push({
      index: chat.index,
      title: chat.title.display,
      preview: hit ? (offset ? "…" : "") + hit.display.slice(offset, offset + 180) : "",
      titleMatch,
      turns: chat.turns,
      turn: !titleMatch && hit ? hit.turn : chat.turns - 1,
    });
  }
  return results.sort((a, b) => Number(b.titleMatch) - Number(a.titleMatch));
}

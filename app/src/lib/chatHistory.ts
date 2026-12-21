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

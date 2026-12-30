import { afterEach, expect, it, vi } from "vitest";
import { chatContext, restoreHistory, indexChats, searchChats } from "./chatHistory";

afterEach(() => vi.unstubAllGlobals());

it("restores a KB's selected turn and marks interrupted requests without resending them", () => {
  const chats = [[{ question: "First?", answer: { summary: "One", claims: [] } }, { question: "Next?" }]];
  vi.stubGlobal("localStorage", { getItem: (key: string) =>
    key === "kb" ? JSON.stringify({ chats, current: 0, selected: 0 }) : null });
  const saved = restoreHistory("kb");
  expect(saved.selected).toBe(0);
  expect(saved.chats[0]![1]?.error).toMatch(/interrupted/);
  expect(chatContext(saved.chats[0]!)).toContain("One");
  expect(chatContext(saved.chats[0]!)).not.toContain("Next?");
  expect(chatContext(restoreHistory("other").chats[0]!)).toBe("");
});

function entry(question: string, summary: string) {
  return { question, answer: { summary, claims: [] }, bundle: null, error: null };
}

it("finds an older chat among 120 conversations and ranks titles first", () => {
  const chats = Array.from({ length: 120 }, (_, i) => [entry("Report " + i, "Details")]);
  chats[0] = [entry("Weekly status", "Đại and Khoa")];
  chats[115] = [entry("Khoa and Đại", "Details"), entry("Follow up", "Done")];
  const results = searchChats(indexChats(chats), "  DAI   khoa ");
  expect(results.map(r => r.index)).toEqual([115, 0]);
  expect(results[0].turn).toBe(1);
  expect(results[1].preview).toContain("Đại");
});

it("opens the matching follow-up, answer or correction and keeps the original chat index", () => {
  const index = indexChats([[], [
    entry("Budget", "Unrelated"),
    entry("Birthday QA", "Long summary ".repeat(30) + "Harbor voucher UI"),
    { ...entry("Next update", "OK"), corrections: [{ title: "Review", message: "Mark as done", batch: "b" }] },
  ]]);
  expect(searchChats(index, "birthday")[0]).toMatchObject({ index: 1, turn: 1, preview: "Birthday QA" });
  expect(searchChats(index, "voucher")[0].preview).toContain("Harbor voucher UI");
  expect(searchChats(index, "mark done")[0]).toMatchObject({ index: 1, turn: 2 });
  expect(searchChats(index, "nothing here")).toEqual([]);
  expect(searchChats(index, " ").map(r => r.turn)).toEqual([-1, 2]);
});

import { afterEach, expect, it, vi } from "vitest";
import { chatContext, restoreHistory } from "./chatHistory";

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

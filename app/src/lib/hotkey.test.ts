import { describe, expect, it } from "vitest";
import { keyLabels, recordShortcut } from "./hotkey";

const optionCommand = { altKey: true, metaKey: true, ctrlKey: false, shiftKey: false, code: "Space" };

describe("Capture shortcut recorder", () => {
  it("uses the physical key and records each modifier once", () => {
    expect(recordShortcut(optionCommand)).toBe("Alt+Super+Space");
    expect(recordShortcut({ ...optionCommand, ctrlKey: true })).toBe("Ctrl+Alt+Super+Space");
    expect(recordShortcut({ ...optionCommand, code: "KeyP", metaKey: false, ctrlKey: true })).toBe("Ctrl+Alt+P");
    expect(recordShortcut({ ...optionCommand, code: "Digit2", shiftKey: true })).toBe("Alt+Shift+Super+2");
  });
  it("waits for the main key and rejects plain typing", () => {
    expect(recordShortcut({ ...optionCommand, code: "MetaRight" })).toBeNull();
    expect(() => recordShortcut({ ...optionCommand, metaKey: false, altKey: false })).toThrow();
    expect(() => recordShortcut({ ...optionCommand, code: "Unidentified" })).toThrow();
  });
  it("displays macOS aliases without repeating the Option key", () => {
    expect(keyLabels("cmd+Option+Alt+Space", true)).toEqual(["⌘ Command", "⌥ Option", "Space"]);
    expect(keyLabels("Ctrl+Alt+Space", false)).toEqual(["Ctrl", "Alt", "Space"]);
  });
});

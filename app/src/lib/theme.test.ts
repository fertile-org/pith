import { afterEach, expect, it, vi } from "vitest";
import { get } from "svelte/store";
import { setTheme } from "@tauri-apps/api/app";
import { chooseTheme, installTheme, preference, reloadTheme } from "./theme";

vi.mock("@tauri-apps/api/app", () => ({ setTheme: vi.fn(async () => {}) }));
vi.mock("@tauri-apps/api/core", () => ({ isTauri: () => true }));
vi.mock("@tauri-apps/api/window", () => ({ getCurrentWindow: () => ({ label: window.name }) }));

let stop: (() => void) | undefined;
afterEach(() => {
  stop?.();
  vi.clearAllMocks();
  vi.unstubAllGlobals();
});

function start(name = "main", stored: string | null = null) {
  const media = Object.assign(new EventTarget(), { matches: true });
  const win = Object.assign(new EventTarget(), { name, matchMedia: () => media });
  const root = { dataset: { theme: "" } };
  const storage = { getItem: () => stored, setItem: (_key: string, value: string) => { stored = value; } };
  vi.stubGlobal("window", win);
  vi.stubGlobal("document", { documentElement: root });
  vi.stubGlobal("localStorage", storage);
  stop = installTheme();
  return { media, win, root, storage };
}

it("uses System by default and tracks OS changes only in that mode", () => {
  const { media, root } = start();
  expect(get(preference)).toBe("system");
  expect(root.dataset.theme).toBe("dark");
  expect(setTheme).toHaveBeenCalledWith(null);
  media.matches = false;
  media.dispatchEvent(new Event("change"));
  expect(root.dataset.theme).toBe("light");
  chooseTheme("dark");
  media.dispatchEvent(new Event("change"));
  expect(root.dataset.theme).toBe("dark");
  expect(setTheme).toHaveBeenLastCalledWith("dark");
  chooseTheme("system");
  expect(root.dataset.theme).toBe("light");
  expect(setTheme).toHaveBeenLastCalledWith(null);
});

it("restores a saved choice, ignoring invalid preferences", () => {
  const { root } = start("main", "invalid");
  expect(get(preference)).toBe("system");
  expect(chooseTheme("light")).toBe(true);
  stop?.();
  stop = installTheme();
  expect(root.dataset.theme).toBe("light");
  expect(get(preference)).toBe("light");
  expect(setTheme).toHaveBeenLastCalledWith("light");
});

it("keeps Quick Capture in sync without overriding the native theme", () => {
  const { win, root, storage } = start("capture", "light");
  storage.setItem("pith.theme", "dark");
  win.dispatchEvent(Object.assign(new Event("storage"), { key: "pith.theme" }));
  expect(root.dataset.theme).toBe("dark");
  storage.setItem("pith.theme", "light");
  reloadTheme();
  expect(root.dataset.theme).toBe("light");
  expect(setTheme).not.toHaveBeenCalled();
});

it("still changes the current window if storage fails", () => {
  const { root, storage } = start();
  storage.setItem = () => { throw new Error("storage unavailable"); };
  expect(chooseTheme("light")).toBe(false);
  expect(root.dataset.theme).toBe("light");
});

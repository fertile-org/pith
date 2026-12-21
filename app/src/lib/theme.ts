import { writable } from "svelte/store";
import { setTheme } from "@tauri-apps/api/app";
import { isTauri } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";

const key = "pith.theme";
export const themes = ["system", "light", "dark"] as const;
export type Theme = (typeof themes)[number];
export const preference = writable<Theme>("system");

function storedTheme(): Theme {
  try {
    const value = localStorage.getItem(key);
    if (value === "dark" || value === "light") return value;
  } catch {
    // Storage may be unavailable. Follow the OS until the user chooses a theme.
  }
  return "system";
}

export function reloadTheme() {
  preference.set(storedTheme());
}

export function chooseTheme(value: Theme): boolean {
  preference.set(value);
  try {
    localStorage.setItem(key, value);
    return true;
  } catch {
    return false;
  }
}

export function installTheme() {
  const system = window.matchMedia("(prefers-color-scheme: dark)");
  const main = isTauri() && getCurrentWindow().label === "main";
  let selected = storedTheme();
  function paint() {
    const resolved = selected === "system" ? (system.matches ? "dark" : "light") : selected;
    document.documentElement.dataset.theme = resolved;
  }
  function sync(event: StorageEvent) {
    if (event.key === key || event.key === null) reloadTheme();
  }
  preference.set(selected);
  const stop = preference.subscribe(value => {
    selected = value;
    paint();
    // Native appearance applies to every Tauri window. Only the main window sets it.
    if (main) void setTheme(value === "system" ? null : value).catch(console.warn);
  });
  system.addEventListener("change", paint);
  window.addEventListener("storage", sync);
  return () => {
    stop();
    system.removeEventListener("change", paint);
    window.removeEventListener("storage", sync);
  };
}

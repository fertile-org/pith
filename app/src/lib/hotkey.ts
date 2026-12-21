type KeyPress = Pick<KeyboardEvent, "code" | "ctrlKey" | "altKey" | "metaKey" | "shiftKey">;

export function recordShortcut(event: KeyPress): string | null {
  const { code, ctrlKey, altKey, metaKey, shiftKey } = event;
  if (/^(Control|Shift|Alt|Meta)(Left|Right)$/.test(code)) return null;
  if (!ctrlKey && !altKey && !metaKey) {
    throw new Error("Hold Control, Alt / Option, or Command / Windows with another key.");
  }
  // Option on macOS can turn event.key into a symbol or a dead key.
  if (!/^(Key[A-Z]|Digit[0-9]|Space|Enter|Arrow(Up|Down|Left|Right)|F([1-9]|1[0-9]|2[0-4])|Comma|Period|Slash|Minus|Equal|BracketLeft|BracketRight|Backslash|Semicolon|Quote|Backquote)$/.test(code)) {
    throw new Error("Try a letter, number, function key or Space.");
  }
  return [ctrlKey && "Ctrl", altKey && "Alt", shiftKey && "Shift", metaKey && "Super",
    code.replace(/^(Key|Digit)/, "")].filter(Boolean).join("+");
}

export function keyLabels(value: string, mac: boolean): string[] {
  const labels: Record<string, string> = {
    ctrl: mac ? "⌃ Control" : "Ctrl", alt: mac ? "⌥ Option" : "Alt",
    shift: mac ? "⇧ Shift" : "Shift", super: mac ? "⌘ Command" : "Super",
    space: "Space", commandorcontrol: mac ? "⌘ Command" : "Ctrl",
    comma: ",", period: ".", slash: "/", minus: "-", equal: "=", bracketleft: "[",
    bracketright: "]", backslash: "\\", semicolon: ";", quote: "'", backquote: "`",
  };
  const aliases: Record<string, string> = { control: "ctrl", option: "alt", cmd: "super", command: "super", cmdorctrl: "commandorcontrol" };
  return [...new Set(value.split("+").map(part => {
    const name = part.trim().toLowerCase();
    return labels[aliases[name] ?? name] ?? part.replace(/^(Key|Digit)/, "");
  }))];
}

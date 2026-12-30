export type UpdatePlatform = "darwin" | "win32" | "linux" | string;

export type DesktopAppInfo = {
  version: string;
  platform: UpdatePlatform;
  arch: string;
  macInPlaceUpdates: boolean;
  inPlaceUpdates: boolean;
};

export type DesktopUpdateInfo =
  | { kind: "download"; version: string; url: string; reason?: string }
  | { kind: "ready"; version: string }
  | { kind: "linux"; version: string }
  | { kind: "move"; version: string };

export type DesktopUpdateCheck = {
  status: "up-to-date" | "available" | "downloading" | "ready" | "failed" | "error";
  version?: string;
  reason?: string;
};

export const LINUX_UPGRADE_COMMAND = "sudo apt update && sudo apt install --only-upgrade pith";

export const LINUX_GUIDE_TEXT =
  "Open Software Updater and install the Pith update, or run this command in a terminal. It updates only Pith.";

export function updateHelperText(info: Pick<DesktopAppInfo, "platform" | "macInPlaceUpdates" | "inPlaceUpdates">): string {
  const inPlace = info.inPlaceUpdates || info.macInPlaceUpdates;
  if ((info.platform === "darwin" || info.platform === "win32") && inPlace) {
    return "Download new versions in the background. They install when you restart Pith.";
  }
  if (info.platform === "linux") {
    return "Tell me when a new version is out. Updates install through apt.";
  }
  return "Tell me when a new version is out.";
}

export function automaticInstallUnavailableText(reason: string | undefined): string | null {
  const detail = typeof reason === "string" ? reason.trim().replace(/\.+$/, "") : "";
  if (!detail) return null;
  return `Automatic install isn't available: ${detail}. Download the update instead.`;
}

export type CheckState =
  | { kind: "idle" }
  | { kind: "checking" }
  | { kind: "up-to-date" }
  | { kind: "available"; version: string }
  | { kind: "downloading"; version: string }
  | { kind: "ready"; version: string }
  | { kind: "failed"; reason: string }
  | { kind: "error" };

export function checkText(state: CheckState): string | null {
  switch (state.kind) {
    case "checking":
      return "Checking…";
    case "up-to-date":
      return "You're up to date.";
    case "available":
      return `Pith ${state.version} is available.`;
    case "downloading":
      return `Downloading Pith ${state.version}…`;
    case "ready":
      return `Pith ${state.version} is ready to install.`;
    case "failed":
      return state.reason;
    case "error":
      return "Couldn't check for updates. Try again later.";
    default:
      return null;
  }
}

export function bannerStatusText(update: DesktopUpdateInfo): string {
  if (update.kind === "ready") return `Pith ${update.version} is ready.`;
  if (update.kind === "move") return `Pith ${update.version} is available. Move Pith to Applications to update.`;
  return `Pith ${update.version} is available.`;
}

export type UpdateBanner =
  | { kind: "download"; version: string; url: string; reason?: string }
  | { kind: "ready"; version: string }
  | { kind: "move"; version: string }
  | { kind: "linux"; version: string };

export type UpdateCheck =
  | { status: "available"; version: string }
  | { status: "downloading"; version: string }
  | { status: "ready"; version: string }
  | { status: "failed"; reason: string }
  | { status: "up-to-date" }
  | { status: "error" };

export type AppUpdateInfo = {
  version: string;
  platform: string;
  arch: string;
  macInPlaceUpdates: boolean;
  inPlaceUpdates: boolean;
};

export const LINUX_UPGRADE_COMMAND = "sudo apt update && sudo apt install --only-upgrade pith";

export const LINUX_GUIDE_TEXT =
  "Open Software Updater and install the Pith update, or run this command in a terminal. It updates only Pith.";

export const DISMISSED_UPDATE_KEY = "pith.dismissedUpdate";

export function updateHelperText(info: Pick<AppUpdateInfo, "platform" | "inPlaceUpdates" | "macInPlaceUpdates">): string {
  if ((info.platform === "darwin" || info.platform === "windows") && info.inPlaceUpdates) {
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

export function bannerStatusText(update: UpdateBanner): string {
  if (update.kind === "ready") return `Pith ${update.version} is ready.`;
  if (update.kind === "move") return `Pith ${update.version} is available. Move Pith to Applications to update.`;
  return `Pith ${update.version} is available.`;
}

export function checkText(state: { kind: string; version?: string; reason?: string }): string | null {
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
      return state.reason ?? null;
    case "error":
      return "Couldn't check for updates. Try again later.";
    default:
      return null;
  }
}

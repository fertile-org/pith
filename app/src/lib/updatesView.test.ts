import { describe, expect, it } from "vitest";
import {
  LINUX_GUIDE_TEXT,
  LINUX_UPGRADE_COMMAND,
  automaticInstallUnavailableText,
  bannerStatusText,
  checkText,
  updateHelperText,
} from "./updatesView";

describe("updatesView", () => {
  it("matches Coppice helper copy with the Pith name", () => {
    expect(updateHelperText({ platform: "darwin", inPlaceUpdates: true, macInPlaceUpdates: true })).toBe(
      "Download new versions in the background. They install when you restart Pith.",
    );
    expect(updateHelperText({ platform: "windows", inPlaceUpdates: true, macInPlaceUpdates: false })).toBe(
      "Download new versions in the background. They install when you restart Pith.",
    );
    expect(updateHelperText({ platform: "linux", inPlaceUpdates: false, macInPlaceUpdates: false })).toBe(
      "Tell me when a new version is out. Updates install through apt.",
    );
    expect(updateHelperText({ platform: "darwin", inPlaceUpdates: false, macInPlaceUpdates: false })).toBe(
      "Tell me when a new version is out.",
    );
  });

  it("reports each check result", () => {
    expect(checkText({ kind: "checking" })).toBe("Checking…");
    expect(checkText({ kind: "up-to-date" })).toBe("You're up to date.");
    expect(checkText({ kind: "available", version: "1.4.0-rc.2" })).toBe("Pith 1.4.0-rc.2 is available.");
    expect(checkText({ kind: "downloading", version: "1.4.0-rc.3" })).toBe("Downloading Pith 1.4.0-rc.3…");
    expect(checkText({ kind: "ready", version: "1.4.0-rc.3" })).toBe("Pith 1.4.0-rc.3 is ready to install.");
    expect(checkText({ kind: "failed", reason: "Move Pith to the Applications folder to update in place." })).toBe(
      "Move Pith to the Applications folder to update in place.",
    );
    expect(checkText({ kind: "error" })).toBe("Couldn't check for updates. Try again later.");
  });

  it("shows why automatic install is unavailable next to Download update", () => {
    expect(
      automaticInstallUnavailableText("The Tauri updater failed to load"),
    ).toBe("Automatic install isn't available: The Tauri updater failed to load. Download the update instead.");
  });

  it("uses the only-upgrade apt command and Coppice banner lines", () => {
    expect(LINUX_UPGRADE_COMMAND).toBe("sudo apt update && sudo apt install --only-upgrade pith");
    expect(LINUX_GUIDE_TEXT).toContain("Software Updater");
    expect(bannerStatusText({ kind: "ready", version: "9.0.0" })).toBe("Pith 9.0.0 is ready.");
    expect(bannerStatusText({ kind: "move", version: "9.0.0" })).toBe(
      "Pith 9.0.0 is available. Move Pith to Applications to update.",
    );
    expect(bannerStatusText({ kind: "linux", version: "9.0.0" })).toBe("Pith 9.0.0 is available.");
  });
});

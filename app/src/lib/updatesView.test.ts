import { describe, expect, it } from "vitest";
import {
  automaticInstallUnavailableText,
  bannerStatusText,
  checkText,
  LINUX_UPGRADE_COMMAND,
  updateHelperText,
} from "./updatesView";

describe("updateHelperText", () => {
  it("matches Coppice helper copy for signed, linux, and unsigned builds", () => {
    expect(updateHelperText({ platform: "darwin", macInPlaceUpdates: true, inPlaceUpdates: true })).toBe(
      "Download new versions in the background. They install when you restart Pith.",
    );
    expect(updateHelperText({ platform: "win32", macInPlaceUpdates: false, inPlaceUpdates: true })).toBe(
      "Download new versions in the background. They install when you restart Pith.",
    );
    expect(updateHelperText({ platform: "linux", macInPlaceUpdates: false, inPlaceUpdates: false })).toBe(
      "Tell me when a new version is out. Updates install through apt.",
    );
    expect(updateHelperText({ platform: "darwin", macInPlaceUpdates: false, inPlaceUpdates: false })).toBe(
      "Tell me when a new version is out.",
    );
  });
});

describe("checkText", () => {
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
});

describe("automaticInstallUnavailableText", () => {
  it("shows why automatic install is unavailable next to Download update", () => {
    expect(
      automaticInstallUnavailableText("The in-place updater is not available."),
    ).toBe("Automatic install isn't available: The in-place updater is not available. Download the update instead.");
    expect(automaticInstallUnavailableText("")).toBeNull();
  });
});

describe("banner and linux guide", () => {
  it("uses the Pith apt package name and Coppice banner copy", () => {
    expect(LINUX_UPGRADE_COMMAND).toBe("sudo apt update && sudo apt install --only-upgrade pith");
    expect(bannerStatusText({ kind: "linux", version: "9.0.0" })).toBe("Pith 9.0.0 is available.");
    expect(bannerStatusText({ kind: "ready", version: "9.0.0" })).toBe("Pith 9.0.0 is ready.");
    expect(bannerStatusText({ kind: "move", version: "9.0.0" })).toBe(
      "Pith 9.0.0 is available. Move Pith to Applications to update.",
    );
  });
});

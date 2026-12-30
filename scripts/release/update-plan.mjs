import { DOWNLOAD_PAGE_URL } from './update-endpoints.mjs';

export const UPDATE_INTERVAL_MS = 4 * 60 * 60 * 1000;

export const IN_PLACE_NOT_AVAILABLE_REASON =
  'Update feed has no newer build for this app (the updater feed may lag latest.json).';

function downloadBanner(version, reason) {
  const banner = { kind: 'download', version, url: DOWNLOAD_PAGE_URL };
  if (typeof reason === 'string' && reason.trim() !== '') banner.reason = reason.trim();
  return banner;
}

function inPlacePlatform(platform) {
  return platform === 'darwin' || platform === 'win32' || platform === 'windows';
}

// Signed macOS/Windows hides the banner until the payload is on disk, unless
// the in-place path failed (Download) or the install cannot update in place (Move).
// Downloading is not a banner. On Linux, a newer package already installed by
// apt is ready to restart into.
export function bannerForUpdate({
  platform,
  inPlaceUpdates,
  macInPlaceUpdates,
  availability,
  download,
  linuxInstalled,
  installBlocked,
  inPlaceUnavailableReason,
}) {
  const inPlace = inPlaceUpdates === true || macInPlaceUpdates === true;
  if (platform === 'linux' && linuxInstalled) return { kind: 'ready', version: linuxInstalled };
  if (platform === 'darwin' && installBlocked && availability?.version) {
    return { kind: 'move', version: availability.version };
  }
  if (inPlacePlatform(platform) && inPlace) {
    if (download?.phase === 'downloaded' && download.version) {
      return { kind: 'ready', version: download.version };
    }
    if (download?.phase === 'failed' && availability?.version) {
      return downloadBanner(availability.version, download.reason || 'Update download failed.');
    }
    return null;
  }
  if (!availability?.version) return null;
  if (platform === 'linux') return { kind: 'linux', version: availability.version };
  if (inPlacePlatform(platform)) {
    return downloadBanner(availability.version, inPlaceUnavailableReason);
  }
  return null;
}

/** Map in-place download state to the Settings → Updates check result. */
export function inPlaceCheckResult({ download, installBlocked, latest, platform }) {
  if (platform === 'darwin' && installBlocked && (download || latest?.status === 'available')) {
    return {
      status: 'failed',
      reason: 'Move Pith to the Applications folder to update in place.',
    };
  }
  if (download?.phase === 'downloaded' && download.version) {
    return { status: 'ready', version: download.version };
  }
  if (download?.phase === 'downloading' && download.version) {
    return { status: 'downloading', version: download.version };
  }
  if (download?.phase === 'failed') {
    return {
      status: 'failed',
      reason: download.reason || 'Update download failed.',
    };
  }
  if (latest?.status === 'available') return { status: 'available', version: latest.version };
  if (latest?.status === 'up-to-date') return { status: 'up-to-date' };
  return { status: 'error' };
}

export const macInPlaceCheckResult = inPlaceCheckResult;

// Starts the check and returns. The check's promise is not awaited.
export function startUpdateLoop({
  enabled,
  check,
  intervalMs = UPDATE_INTERVAL_MS,
  setIntervalImpl = setInterval,
  clearIntervalImpl = clearInterval,
}) {
  if (!enabled) return { stop() {} };
  const timer = setIntervalImpl(() => {
    void check();
  }, intervalMs);
  timer.unref?.();
  void check();
  return {
    stop() {
      clearIntervalImpl(timer);
    },
  };
}

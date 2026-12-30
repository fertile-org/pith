// Matches the Debian package name Tauri writes for productName Pith.
export const DEB_PACKAGE = 'pith';
export const INSTALL_POLL_MS = 10 * 1000;

// The control Version is the app version with `-rc.` written as `~rc.`
// (scripts/release/version.mjs). Anything else is not ours and reads as null.
export function appVersionFromDeb(debVersion) {
  const version = String(debVersion ?? '').trim().replace(/~rc\./, '-rc.');
  return /^\d+\.\d+\.\d+(?:-rc\.\d+)?$/.test(version) ? version : null;
}

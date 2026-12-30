#!/usr/bin/env node
// Writes updater-mode.json baked into the packaged app.
// In-place install is on only when the platform can actually replace itself:
// macOS needs CSC_LINK (Developer ID) and TAURI_SIGNING_PRIVATE_KEY; Windows
// needs TAURI_SIGNING_PRIVATE_KEY. Unsigned / unsigned-updater builds stay
// false and the app offers a download link instead of installing in place.

import { writeFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';
import { parseArgs } from 'node:util';
import { updateBase } from './update-endpoints.mjs';

function present(value) {
  return typeof value === 'string' && value.trim() !== '';
}

export function inPlaceUpdatesEnabled(env, platform) {
  const updaterKey = present(env.TAURI_SIGNING_PRIVATE_KEY);
  if (platform === 'darwin' || platform === 'macos') {
    return updaterKey && present(env.CSC_LINK);
  }
  if (platform === 'win32' || platform === 'windows') {
    return updaterKey;
  }
  return false;
}

export function updaterModeJson(env, platform) {
  const inPlace = inPlaceUpdatesEnabled(env, platform);
  return `${JSON.stringify({
    inPlaceUpdates: inPlace,
    macInPlaceUpdates: platform === 'darwin' || platform === 'macos' ? inPlace : false,
    updateBase: updateBase(env.PITH_UPDATE_BASE),
  })}\n`;
}

export function readUpdaterMode(jsonText) {
  try {
    const parsed = JSON.parse(jsonText);
    return parsed?.inPlaceUpdates === true || parsed?.macInPlaceUpdates === true;
  } catch {
    return false;
  }
}

export function readUpdateBase(jsonText) {
  try {
    const value = JSON.parse(jsonText)?.updateBase;
    if (typeof value !== 'string') return null;
    const trimmed = value.trim();
    return trimmed === '' ? null : trimmed;
  } catch {
    return null;
  }
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  const { values } = parseArgs({
    options: {
      platform: { type: 'string' },
      out: { type: 'string' },
    },
  });
  if (!values.platform || !values.out) {
    console.error('usage: updater-mode.mjs --platform darwin|windows|linux --out updater-mode.json');
    process.exit(2);
  }
  try {
    writeFileSync(values.out, updaterModeJson(process.env, values.platform));
  } catch (err) {
    console.error(err.message);
    process.exit(1);
  }
}

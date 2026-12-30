#!/usr/bin/env node
// Writes updater-mode.json for a packaged Pith build.
// macOS in-place install needs CSC_LINK (Developer ID) and the Tauri signing key.
// Windows in-place install needs the Tauri signing key. Linux never uses it.
//
//   node scripts/release/updater-mode.mjs --out app/src-tauri/updater-mode.json

import { writeFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';
import { parseArgs } from 'node:util';

export const DEFAULT_UPDATE_BASE = 'https://apt.pith.getcoppice.app';

function rejectUpdateBase(detail) {
  throw new Error(`PITH_UPDATE_BASE must be an https origin with no path: ${detail}`);
}

function rawPath(candidate) {
  const scheme = candidate.match(/^([a-zA-Z][a-zA-Z+\-.]*):/);
  if (!scheme) return candidate;
  let rest = candidate.slice(scheme[0].length);
  if (rest.startsWith('//')) rest = rest.slice(2);
  const at = rest.lastIndexOf('@');
  if (at !== -1) rest = rest.slice(at + 1);
  const cut = rest.search(/[/?#]/);
  return cut === -1 ? '' : rest.slice(cut);
}

export function updateBase(value) {
  const raw = typeof value === 'string' ? value.trim() : '';
  const candidate = raw || DEFAULT_UPDATE_BASE;
  if (candidate.includes('\\')) rejectUpdateBase('it must not include a backslash');
  let url;
  try {
    url = new URL(candidate);
  } catch {
    rejectUpdateBase(JSON.stringify(candidate));
  }
  if (url.protocol !== 'https:') rejectUpdateBase('it must start with https://');
  if (!url.hostname) rejectUpdateBase('it needs a host');
  if (url.username || url.password) rejectUpdateBase('it must not include credentials');
  if (url.search || url.hash) rejectUpdateBase('it must not include a query or fragment');
  const path = rawPath(candidate);
  if (path !== '' && !/^\/+$/.test(path)) rejectUpdateBase(`it must not include a path (${path})`);
  return `https://${url.host}`;
}

function present(value) {
  return typeof value === 'string' && value.trim() !== '';
}

export function macInPlaceUpdatesEnabled(env) {
  return present(env.CSC_LINK) && present(env.TAURI_SIGNING_PRIVATE_KEY);
}

export function windowsInPlaceUpdatesEnabled(env) {
  return present(env.TAURI_SIGNING_PRIVATE_KEY);
}

export function updaterModeJson(env) {
  return `${JSON.stringify({
    macInPlaceUpdates: macInPlaceUpdatesEnabled(env),
    windowsInPlaceUpdates: windowsInPlaceUpdatesEnabled(env),
    updateBase: updateBase(env.PITH_UPDATE_BASE),
  })}\n`;
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  const { values } = parseArgs({ options: { out: { type: 'string' } } });
  if (!values.out) {
    console.error('usage: updater-mode.mjs --out updater-mode.json');
    process.exit(2);
  }
  try {
    writeFileSync(values.out, updaterModeJson(process.env));
  } catch (err) {
    console.error(err.message);
    process.exit(1);
  }
}

#!/usr/bin/env node
// Writes the Tauri updater static JSON. File URLs are absolute GitHub release
// asset URLs so the manifest can live on GitHub Pages while the payloads stay
// on the release. Linux is omitted: .deb updates go through apt.

import { readFileSync } from 'node:fs';
import { mkdirSync, writeFileSync } from 'node:fs';
import { dirname } from 'node:path';
import { parseArgs } from 'node:util';
import { pathToFileURL } from 'node:url';

function signatureText(sigPath) {
  return readFileSync(sigPath, 'utf8').trim();
}

export function renderTauriFeed({ version, pubDate, platforms }) {
  if (!version) throw new Error('version is required');
  const body = {
    version,
    pub_date: pubDate ?? new Date().toISOString(),
    platforms: {},
  };
  for (const [key, file] of Object.entries(platforms)) {
    if (!file?.url || !file?.signature) {
      throw new Error(`platform ${key} needs url and signature`);
    }
    body.platforms[key] = { url: file.url, signature: file.signature };
  }
  if (Object.keys(body.platforms).length === 0) {
    throw new Error('tauri.json needs at least one platform');
  }
  return `${JSON.stringify(body, null, 2)}\n`;
}

export function platformEntry(assetBase, fileName, sigPath) {
  const base = assetBase.replace(/\/$/, '');
  return {
    url: `${base}/${fileName}`,
    signature: signatureText(sigPath),
  };
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  const { values } = parseArgs({
    options: {
      version: { type: 'string' },
      'asset-base': { type: 'string' },
      out: { type: 'string' },
      date: { type: 'string' },
      'darwin-aarch64': { type: 'string' },
      'darwin-aarch64-sig': { type: 'string' },
      'darwin-x86_64': { type: 'string' },
      'darwin-x86_64-sig': { type: 'string' },
      'windows-x86_64': { type: 'string' },
      'windows-x86_64-sig': { type: 'string' },
    },
  });
  try {
    if (!values.version || !values['asset-base'] || !values.out) {
      throw new Error('usage: tauri-feed.mjs --version V --asset-base URL --out tauri.json ...');
    }
    const platforms = {};
    const pairs = [
      ['darwin-aarch64', values['darwin-aarch64'], values['darwin-aarch64-sig']],
      ['darwin-x86_64', values['darwin-x86_64'], values['darwin-x86_64-sig']],
      ['windows-x86_64', values['windows-x86_64'], values['windows-x86_64-sig']],
    ];
    for (const [key, file, sig] of pairs) {
      if (!file && !sig) continue;
      if (!file || !sig) throw new Error(`${key} needs both the payload and the .sig`);
      platforms[key] = platformEntry(values['asset-base'], file, sig);
    }
    mkdirSync(dirname(values.out), { recursive: true });
    writeFileSync(values.out, renderTauriFeed({ version: values.version, pubDate: values.date, platforms }));
  } catch (err) {
    console.error(err.message);
    process.exit(1);
  }
}

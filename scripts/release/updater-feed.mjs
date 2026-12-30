#!/usr/bin/env node
// Builds the Tauri `platforms` object for updates/latest.json from signed
// release assets. Missing signatures skip that platform; the Coppice-style
// tag/url fields are written either way so version checks still work.

import { existsSync } from 'node:fs';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';
import { parseArgs } from 'node:util';
import { latestJson, readSignature } from './latest-json.mjs';

const PLATFORMS = [
  {
    key: 'darwin-aarch64',
    file: (version) => `Pith-${version}-mac-arm64.app.tar.gz`,
  },
  {
    key: 'darwin-x86_64',
    file: (version) => `Pith-${version}-mac-x64.app.tar.gz`,
  },
  {
    key: 'windows-x86_64',
    file: (version) => `Pith-${version}-windows-x64.exe`,
  },
];

export function collectPlatforms({ dir, version, assetBase }) {
  const platforms = {};
  const base = String(assetBase).replace(/\/$/, '');
  for (const platform of PLATFORMS) {
    const name = platform.file(version);
    const payload = join(dir, name);
    const sig = `${payload}.sig`;
    if (!existsSync(payload) || !existsSync(sig)) continue;
    platforms[platform.key] = {
      signature: readSignature(sig),
      url: `${base}/${name}`,
    };
  }
  return platforms;
}

export function updaterFeedJson({ tag, repo, version, dir, assetBase, pubDate }) {
  const platforms = collectPlatforms({ dir, version, assetBase });
  return latestJson({
    tag,
    repo,
    platforms: Object.keys(platforms).length > 0 ? platforms : null,
    pubDate,
  });
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  const { values } = parseArgs({
    options: {
      tag: { type: 'string' },
      repo: { type: 'string' },
      version: { type: 'string' },
      dir: { type: 'string' },
      'asset-base': { type: 'string' },
      out: { type: 'string' },
    },
  });
  try {
    if (!values.out || !values.dir || !values.version || !values['asset-base']) {
      throw new Error('--out, --dir, --version and --asset-base are required');
    }
    const { mkdirSync, writeFileSync } = await import('node:fs');
    const { dirname } = await import('node:path');
    mkdirSync(dirname(values.out), { recursive: true });
    writeFileSync(
      values.out,
      updaterFeedJson({
        tag: values.tag,
        repo: values.repo,
        version: values.version,
        dir: values.dir,
        assetBase: values['asset-base'],
      }),
    );
  } catch (err) {
    console.error(err.message);
    process.exit(1);
  }
}

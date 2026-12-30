#!/usr/bin/env node
// Writes updates/latest.json for the update host: the newest published
// release, small enough to fetch every few hours from every install.
// Tauri's updater also reads this file when `platforms` is present.
//
//   node scripts/release/latest-json.mjs --tag v0.1.0-rc.8 --repo fertile-org/pith --out site/updates/latest.json

import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname } from 'node:path';
import { parseArgs } from 'node:util';
import { pathToFileURL } from 'node:url';
import { versionFromTag } from './update-check.mjs';

const TAG_RE = /^v\d+\.\d+\.\d+(?:-rc\.\d+)?$/;

export function latestJson({ tag, repo, platforms = null, notes = '', pubDate = null }) {
  if (!TAG_RE.test(tag ?? '')) throw new Error(`unsupported release tag ${JSON.stringify(tag)}`);
  if (!/^[\w.-]+\/[\w.-]+$/.test(repo ?? '')) throw new Error(`bad repository ${JSON.stringify(repo)}`);
  const body = {
    version: versionFromTag(tag),
    tag,
    url: `https://github.com/${repo}/releases/tag/${tag}`,
  };
  if (platforms && typeof platforms === 'object' && Object.keys(platforms).length > 0) {
    body.notes = notes;
    body.pub_date = pubDate ?? new Date().toISOString();
    body.platforms = platforms;
  }
  return `${JSON.stringify(body)}\n`;
}

export function readSignature(sigPath) {
  return readFileSync(sigPath, 'utf8').trim();
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  const { values } = parseArgs({
    options: {
      tag: { type: 'string' },
      repo: { type: 'string' },
      out: { type: 'string' },
      platforms: { type: 'string' },
    },
  });
  try {
    if (!values.out) throw new Error('--out is required');
    mkdirSync(dirname(values.out), { recursive: true });
    const platforms = values.platforms ? JSON.parse(values.platforms) : null;
    writeFileSync(values.out, latestJson({ tag: values.tag, repo: values.repo, platforms }));
  } catch (err) {
    console.error(err.message);
    process.exit(1);
  }
}

#!/usr/bin/env node
// Picks the release whose apt repo should be published to GitHub Pages.
// Drafts are ignored. Prereleases compete with final releases by version.

import { spawnSync } from 'node:child_process';
import { appendFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';

const TAG_RE = /^v\d+\.\d+\.\d+(?:-rc\.\d+)?$/;

function parse(tagOrVersion) {
  const raw = String(tagOrVersion).replace(/^v/, '');
  const match = /^(\d+)\.(\d+)\.(\d+)(?:-rc\.(\d+))?$/.exec(raw);
  if (!match) return null;
  return {
    core: [Number(match[1]), Number(match[2]), Number(match[3])],
    rc: match[4] === undefined ? null : Number(match[4]),
  };
}

export function versionFromTag(tag) {
  return String(tag).replace(/^v/, '');
}

export function isNewer(latestTag, current) {
  const a = parse(latestTag);
  const b = parse(current);
  if (!a || !b) return false;
  for (let i = 0; i < 3; i += 1) {
    if (a.core[i] !== b.core[i]) return a.core[i] > b.core[i];
  }
  if (a.rc === b.rc) return false;
  if (a.rc === null) return true;
  if (b.rc === null) return false;
  return a.rc > b.rc;
}

export function selectPublishedRelease(releases) {
  let best = null;
  for (const release of releases ?? []) {
    if (!release) continue;
    if (release.draft === true || release.isDraft === true) continue;
    const tag = release.tag_name ?? release.tagName;
    if (typeof tag !== 'string' || !TAG_RE.test(tag)) continue;
    if (!best || isNewer(tag, best.tag)) best = { tag, version: versionFromTag(tag) };
  }
  return best;
}

function writeOutput(chosen) {
  const line = `tag=${chosen.tag}\nversion=${chosen.version}\n`;
  if (process.env.GITHUB_OUTPUT) appendFileSync(process.env.GITHUB_OUTPUT, line);
  process.stdout.write(line);
}

function fail(message) {
  console.error(message);
  process.exit(1);
}

// A published event can be an older release published again. Pages always
// mirrors the newest published release, so the event's tag only joins the list.
export function selectForEvent(eventTag, listed) {
  return selectPublishedRelease([...(listed ?? []), { tag_name: eventTag, draft: false }]);
}

async function main() {
  if (process.env.EVENT_NAME === 'release' && process.env.EVENT_DRAFT === 'true') {
    fail('Refusing to publish apt metadata for a draft release.');
  }

  const listed = spawnSync(
    'gh',
    ['release', 'list', '--limit', '100', '--json', 'tagName,isDraft'],
    { encoding: 'utf8' },
  );
  if (listed.status !== 0) fail(listed.stderr || 'gh release list failed');
  const releases = JSON.parse(listed.stdout);
  const chosen =
    process.env.EVENT_NAME === 'release'
      ? selectForEvent(process.env.EVENT_TAG, releases)
      : selectPublishedRelease(releases);
  if (!chosen) fail('No published release to mirror.');
  writeOutput(chosen);
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  await main();
}

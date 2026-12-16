#!/usr/bin/env node
// Validate a release tag and optionally rewrite app versions from it.
// Prints version= / prerelease= lines for $GITHUB_OUTPUT.
//
//   node scripts/release/version.mjs <tag>           # validate + print
//   node scripts/release/version.mjs <tag> --write   # also rewrite package files

import { readFile, writeFile } from 'node:fs/promises';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '../..');
const NUM = '(0|[1-9]\\d*)';
const TAG_RE = new RegExp(`^v(${NUM}\\.${NUM}\\.${NUM}(-rc\\.${NUM})?)$`);

export function parseReleaseTag(tag) {
  const match = typeof tag === 'string' ? TAG_RE.exec(tag) : null;
  if (!match) {
    throw new Error(`invalid release tag ${JSON.stringify(tag)}: expected vX.Y.Z or vX.Y.Z-rc.N`);
  }
  return { version: match[1], prerelease: match[5] !== undefined };
}

// Debian splits on the last hyphen, so 0.1.0-rc.7 is upstream 0.1.0 with
// revision rc.7 and sorts AFTER the final 0.1.0. A tilde sorts before the
// end of the upstream version, so 0.1.0~rc.7 < 0.1.0. The app version, git
// tag, and installer file name keep the hyphen. Tauri writes Version as-is.
const APP_VERSION_RE = new RegExp(`^${NUM}\\.${NUM}\\.${NUM}(-rc\\.${NUM})?$`);

export function debianPackageVersion(appVersion) {
  if (typeof appVersion !== 'string' || !APP_VERSION_RE.test(appVersion)) {
    throw new Error(`invalid app version ${JSON.stringify(appVersion)}: expected X.Y.Z or X.Y.Z-rc.N`);
  }
  return appVersion.replace(/-rc\./, '~rc.');
}

async function setJsonVersion(file, version) {
  const data = JSON.parse(await readFile(file, 'utf8'));
  data.version = version;
  await writeFile(file, `${JSON.stringify(data, null, 2)}\n`);
}

async function setCargoTomlVersion(file, version) {
  const text = await readFile(file, 'utf8');
  if (!/^version\s*=\s*"[^"]*"/m.test(text)) {
    throw new Error(`${file} has no top-level version = "..."`);
  }
  await writeFile(file, text.replace(/^version\s*=\s*"[^"]*"/m, `version = "${version}"`));
}

async function main() {
  const args = process.argv.slice(2);
  const write = args.includes('--write');
  const tag = args.find((a) => a !== '--write');
  if (!tag) {
    console.error('usage: version.mjs <tag> [--write]');
    process.exit(2);
  }
  let parsed;
  try {
    parsed = parseReleaseTag(tag);
  } catch (err) {
    console.error(err.message);
    process.exit(1);
  }
  if (write) {
    await setJsonVersion(join(root, 'app/package.json'), parsed.version);
    await setJsonVersion(join(root, 'app/src-tauri/tauri.conf.json'), parsed.version);
    await setCargoTomlVersion(join(root, 'app/src-tauri/Cargo.toml'), parsed.version);
  }
  console.log(`version=${parsed.version}`);
  console.log(`prerelease=${parsed.prerelease}`);
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  await main();
}

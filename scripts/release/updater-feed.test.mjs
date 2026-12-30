import assert from 'node:assert/strict';
import { mkdtempSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

import { collectPlatforms, updaterFeedJson } from './updater-feed.mjs';
import { readLatestManifest } from './update-check.mjs';

test('collectPlatforms includes only payloads that have a signature file', () => {
  const dir = mkdtempSync(join(tmpdir(), 'pith-updater-feed-'));
  writeFileSync(join(dir, 'Pith-0.2.0-mac-arm64.app.tar.gz'), 'arm');
  writeFileSync(join(dir, 'Pith-0.2.0-mac-arm64.app.tar.gz.sig'), 'sig-arm\n');
  writeFileSync(join(dir, 'Pith-0.2.0-mac-x64.app.tar.gz'), 'x64');
  writeFileSync(join(dir, 'Pith-0.2.0-windows-x64.exe'), 'exe');
  writeFileSync(join(dir, 'Pith-0.2.0-windows-x64.exe.sig'), 'sig-win\n');

  const platforms = collectPlatforms({
    dir,
    version: '0.2.0',
    assetBase: 'https://github.com/fertile-org/pith/releases/download/v0.2.0',
  });
  assert.deepEqual(Object.keys(platforms).sort(), ['darwin-aarch64', 'windows-x86_64']);
  assert.equal(platforms['darwin-aarch64'].signature, 'sig-arm');
  assert.equal(
    platforms['windows-x86_64'].url,
    'https://github.com/fertile-org/pith/releases/download/v0.2.0/Pith-0.2.0-windows-x64.exe',
  );
});

test('updaterFeedJson still writes the Coppice check fields when no signatures exist', () => {
  const dir = mkdtempSync(join(tmpdir(), 'pith-updater-feed-empty-'));
  const body = JSON.parse(
    updaterFeedJson({
      tag: 'v0.2.0',
      repo: 'fertile-org/pith',
      version: '0.2.0',
      dir,
      assetBase: 'https://github.com/fertile-org/pith/releases/download/v0.2.0',
    }),
  );
  assert.deepEqual(readLatestManifest(body), {
    tag: 'v0.2.0',
    url: 'https://github.com/fertile-org/pith/releases/tag/v0.2.0',
  });
  assert.equal(body.platforms, undefined);
});

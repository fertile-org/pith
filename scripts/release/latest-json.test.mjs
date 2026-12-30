import assert from 'node:assert/strict';
import test from 'node:test';

import { latestJson } from './latest-json.mjs';
import { readLatestManifest } from './update-check.mjs';

test('latest.json names the tag and its release page', () => {
  const body = JSON.parse(latestJson({ tag: 'v0.1.0-rc.8', repo: 'fertile-org/pith' }));
  assert.deepEqual(body, {
    version: '0.1.0-rc.8',
    tag: 'v0.1.0-rc.8',
    url: 'https://github.com/fertile-org/pith/releases/tag/v0.1.0-rc.8',
  });
  assert.deepEqual(readLatestManifest(body), { tag: body.tag, url: body.url });
  assert.throws(() => latestJson({ tag: 'latest', repo: 'fertile-org/pith' }));
});

test('latest.json can carry Tauri platforms without losing the Coppice check fields', () => {
  const platforms = {
    'darwin-aarch64': {
      signature: 'sig-arm',
      url: 'https://github.com/fertile-org/pith/releases/download/v0.2.0/Pith-0.2.0-mac-arm64.app.tar.gz',
    },
  };
  const body = JSON.parse(
    latestJson({
      tag: 'v0.2.0',
      repo: 'fertile-org/pith',
      platforms,
      pubDate: '2026-12-30T00:00:00.000Z',
    }),
  );
  assert.equal(body.tag, 'v0.2.0');
  assert.equal(body.url, 'https://github.com/fertile-org/pith/releases/tag/v0.2.0');
  assert.deepEqual(body.platforms, platforms);
  assert.deepEqual(readLatestManifest(body), { tag: 'v0.2.0', url: body.url });
});

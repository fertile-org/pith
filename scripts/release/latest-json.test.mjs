import assert from 'node:assert/strict';
import test from 'node:test';

import { latestJson } from './latest-json.mjs';

test('latest.json names the tag and its release page', () => {
  const body = JSON.parse(latestJson({ tag: 'v0.1.0-rc.8', repo: 'fertile-org/pith' }));
  assert.deepEqual(body, {
    version: '0.1.0-rc.8',
    tag: 'v0.1.0-rc.8',
    url: 'https://github.com/fertile-org/pith/releases/tag/v0.1.0-rc.8',
  });
  assert.throws(() => latestJson({ tag: 'latest', repo: 'fertile-org/pith' }));
});

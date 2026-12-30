import assert from 'node:assert/strict';
import test from 'node:test';

import {
  DEFAULT_UPDATE_BASE,
  macInPlaceUpdatesEnabled,
  updateBase,
  updaterModeJson,
  windowsInPlaceUpdatesEnabled,
} from './updater-mode.mjs';

test('in-place flags follow CSC_LINK and the Tauri signing key', () => {
  assert.equal(macInPlaceUpdatesEnabled({}), false);
  assert.equal(macInPlaceUpdatesEnabled({ CSC_LINK: 'cert' }), false);
  assert.equal(macInPlaceUpdatesEnabled({ TAURI_SIGNING_PRIVATE_KEY: 'key' }), false);
  assert.equal(macInPlaceUpdatesEnabled({ CSC_LINK: 'cert', TAURI_SIGNING_PRIVATE_KEY: 'key' }), true);
  assert.equal(windowsInPlaceUpdatesEnabled({ TAURI_SIGNING_PRIVATE_KEY: 'key' }), true);
  assert.equal(windowsInPlaceUpdatesEnabled({ CSC_LINK: 'cert' }), false);
});

test('updater-mode.json records the validated update base', () => {
  const parsed = JSON.parse(updaterModeJson({}));
  assert.equal(parsed.macInPlaceUpdates, false);
  assert.equal(parsed.windowsInPlaceUpdates, false);
  assert.equal(parsed.updateBase, DEFAULT_UPDATE_BASE);
  assert.equal(updateBase('https://apt.example.com/'), 'https://apt.example.com');
  assert.throws(() => updateBase('http://apt.example.com'), /PITH_UPDATE_BASE/);
});

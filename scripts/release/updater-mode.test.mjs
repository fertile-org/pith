import assert from 'node:assert/strict';
import test from 'node:test';

import {
  inPlaceUpdatesEnabled,
  readUpdateBase,
  readUpdaterMode,
  updaterModeJson,
} from './updater-mode.mjs';

test('in-place updates turn on only when the platform signing secrets are present', () => {
  assert.equal(inPlaceUpdatesEnabled({}, 'darwin'), false);
  assert.equal(inPlaceUpdatesEnabled({ CSC_LINK: 'cert' }, 'darwin'), false);
  assert.equal(inPlaceUpdatesEnabled({ TAURI_SIGNING_PRIVATE_KEY: 'key' }, 'darwin'), false);
  assert.equal(inPlaceUpdatesEnabled({ CSC_LINK: '', TAURI_SIGNING_PRIVATE_KEY: 'key' }, 'darwin'), false);
  assert.equal(inPlaceUpdatesEnabled({ CSC_LINK: '   ', TAURI_SIGNING_PRIVATE_KEY: 'key' }, 'darwin'), false);
  assert.equal(
    inPlaceUpdatesEnabled({ CSC_LINK: 'cert', TAURI_SIGNING_PRIVATE_KEY: 'key' }, 'darwin'),
    true,
  );
  assert.equal(inPlaceUpdatesEnabled({ TAURI_SIGNING_PRIVATE_KEY: 'key' }, 'windows'), true);
  assert.equal(inPlaceUpdatesEnabled({ CSC_LINK: 'cert' }, 'windows'), false);
  assert.equal(inPlaceUpdatesEnabled({ TAURI_SIGNING_PRIVATE_KEY: 'key' }, 'linux'), false);
});

test('updaterModeJson records the signed flag and a validated update base', () => {
  assert.equal(
    updaterModeJson({ CSC_LINK: 'cert', TAURI_SIGNING_PRIVATE_KEY: 'key' }, 'darwin'),
    '{"inPlaceUpdates":true,"macInPlaceUpdates":true,"updateBase":"https://apt.pith.getcoppice.app"}\n',
  );
  assert.equal(
    updaterModeJson({}, 'darwin'),
    '{"inPlaceUpdates":false,"macInPlaceUpdates":false,"updateBase":"https://apt.pith.getcoppice.app"}\n',
  );
  assert.equal(
    updaterModeJson({ PITH_UPDATE_BASE: 'https://apt.example.com/' }, 'linux'),
    '{"inPlaceUpdates":false,"macInPlaceUpdates":false,"updateBase":"https://apt.example.com"}\n',
  );
  assert.throws(
    () => updaterModeJson({ PITH_UPDATE_BASE: 'http://apt.example.com' }, 'darwin'),
    /PITH_UPDATE_BASE/,
  );
});

test('updater mode and packaged update base come from updater-mode.json', () => {
  for (const [raw, expected] of [
    ['{"inPlaceUpdates":true}\n', true],
    ['{"macInPlaceUpdates":true}\n', true],
    ['{"inPlaceUpdates":false}\n', false],
    ['', false],
    ['{', false],
  ]) {
    assert.equal(readUpdaterMode(raw), expected, raw);
  }
  assert.equal(readUpdateBase('{"updateBase":"https://apt.example.com"}'), 'https://apt.example.com');
  assert.equal(readUpdateBase('{"updateBase":"  "}'), null);
  assert.equal(readUpdateBase(''), null);
  assert.equal(readUpdateBase('{'), null);
});

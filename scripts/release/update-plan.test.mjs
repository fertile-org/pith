import assert from 'node:assert/strict';
import test from 'node:test';

import { DOWNLOAD_PAGE_URL } from './update-endpoints.mjs';
import {
  UPDATE_INTERVAL_MS,
  bannerForUpdate,
  inPlaceCheckResult,
  startUpdateLoop,
} from './update-plan.mjs';

const available = { version: '1.4.0-rc.2', url: 'https://example/rc' };

test('bannerForUpdate covers linux, mac download, ready, failed, move, and quiet paths', () => {
  for (const [input, expected] of [
    [
      { platform: 'linux', inPlaceUpdates: false, availability: available, download: null },
      { kind: 'linux', version: '1.4.0-rc.2' },
    ],
    [
      {
        platform: 'linux',
        inPlaceUpdates: false,
        availability: available,
        download: null,
        linuxInstalled: '1.4.0-rc.2',
      },
      { kind: 'ready', version: '1.4.0-rc.2' },
    ],
    [
      { platform: 'darwin', inPlaceUpdates: false, availability: available, download: null },
      { kind: 'download', version: '1.4.0-rc.2', url: DOWNLOAD_PAGE_URL },
    ],
    [
      {
        platform: 'darwin',
        inPlaceUpdates: false,
        availability: available,
        download: null,
        inPlaceUnavailableReason:
          'The in-place updater is not available.',
      },
      {
        kind: 'download',
        version: '1.4.0-rc.2',
        url: DOWNLOAD_PAGE_URL,
        reason: 'The in-place updater is not available.',
      },
    ],
    [
      {
        platform: 'darwin',
        inPlaceUpdates: true,
        availability: available,
        download: { phase: 'downloading', version: '1.4.0-rc.2' },
      },
      null,
    ],
    [
      {
        platform: 'darwin',
        inPlaceUpdates: true,
        availability: available,
        download: { phase: 'downloaded', version: '1.4.0-rc.2' },
      },
      { kind: 'ready', version: '1.4.0-rc.2' },
    ],
    [
      {
        platform: 'darwin',
        inPlaceUpdates: true,
        availability: available,
        download: { phase: 'failed', version: '1.4.0-rc.2', reason: 'offline' },
      },
      { kind: 'download', version: '1.4.0-rc.2', url: DOWNLOAD_PAGE_URL, reason: 'offline' },
    ],
    [
      {
        platform: 'darwin',
        inPlaceUpdates: true,
        availability: available,
        download: null,
        installBlocked: true,
      },
      { kind: 'move', version: '1.4.0-rc.2' },
    ],
    [{ platform: 'linux', inPlaceUpdates: false, availability: null, download: null }, null],
    [
      {
        platform: 'win32',
        inPlaceUpdates: true,
        availability: available,
        download: { phase: 'downloaded', version: '1.4.0-rc.2' },
      },
      { kind: 'ready', version: '1.4.0-rc.2' },
    ],
    [
      { platform: 'win32', inPlaceUpdates: false, availability: available, download: null },
      { kind: 'download', version: '1.4.0-rc.2', url: DOWNLOAD_PAGE_URL },
    ],
  ]) {
    assert.deepEqual(bannerForUpdate(input), expected);
  }
});

test('inPlaceCheckResult reports downloading, ready, and failed outcomes', () => {
  assert.deepEqual(
    inPlaceCheckResult({
      download: { phase: 'downloading', version: '1.2.0' },
      installBlocked: false,
      latest: { status: 'available', version: '1.2.0' },
    }),
    { status: 'downloading', version: '1.2.0' },
  );
  assert.deepEqual(
    inPlaceCheckResult({
      download: { phase: 'downloaded', version: '1.2.0' },
      installBlocked: false,
      latest: { status: 'available', version: '1.2.0' },
    }),
    { status: 'ready', version: '1.2.0' },
  );
  assert.deepEqual(
    inPlaceCheckResult({
      download: { phase: 'failed', version: '1.2.0', reason: 'network down' },
      installBlocked: false,
      latest: { status: 'available', version: '1.2.0' },
    }),
    { status: 'failed', reason: 'network down' },
  );
  assert.deepEqual(
    inPlaceCheckResult({
      download: null,
      installBlocked: true,
      latest: { status: 'available', version: '1.2.0' },
      platform: 'darwin',
    }),
    {
      status: 'failed',
      reason: 'Move Pith to the Applications folder to update in place.',
    },
  );
});

test('the update loop returns before the check finishes and respects automaticUpdates', async () => {
  let release;
  let intervalMs;
  const check = () =>
    new Promise((resolve) => {
      release = resolve;
    });
  const loop = startUpdateLoop({
    enabled: true,
    check,
    setIntervalImpl: (_fn, ms) => {
      intervalMs = ms;
      return 1;
    },
    clearIntervalImpl: () => {},
  });
  assert.equal(typeof release, 'function');
  assert.equal(intervalMs, UPDATE_INTERVAL_MS);
  loop.stop();
  release();

  let calls = 0;
  const off = startUpdateLoop({
    enabled: false,
    check: () => {
      calls += 1;
    },
  });
  assert.equal(calls, 0);
  off.stop();
});

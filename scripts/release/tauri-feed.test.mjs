import assert from 'node:assert/strict';
import { mkdtempSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

import { platformEntry, renderTauriFeed } from './tauri-feed.mjs';

test('tauri.json points macOS and Windows payloads at the release assets', () => {
  const dir = mkdtempSync(join(tmpdir(), 'pith-tauri-feed-'));
  const armSig = join(dir, 'arm.sig');
  const winSig = join(dir, 'win.sig');
  writeFileSync(armSig, 'arm-signature\n');
  writeFileSync(winSig, 'win-signature\n');
  const json = JSON.parse(
    renderTauriFeed({
      version: '1.2.0-rc.3',
      pubDate: '2026-10-17T00:00:00.000Z',
      platforms: {
        'darwin-aarch64': platformEntry(
          'https://github.com/fertile-org/pith/releases/download/v1.2.0-rc.3',
          'Pith-1.2.0-rc.3-mac-arm64.app.tar.gz',
          armSig,
        ),
        'windows-x86_64': platformEntry(
          'https://github.com/fertile-org/pith/releases/download/v1.2.0-rc.3',
          'Pith-1.2.0-rc.3-windows-x64.exe',
          winSig,
        ),
      },
    }),
  );
  assert.equal(json.version, '1.2.0-rc.3');
  assert.equal(
    json.platforms['darwin-aarch64'].url,
    'https://github.com/fertile-org/pith/releases/download/v1.2.0-rc.3/Pith-1.2.0-rc.3-mac-arm64.app.tar.gz',
  );
  assert.equal(json.platforms['darwin-aarch64'].signature, 'arm-signature');
  assert.equal(json.platforms['windows-x86_64'].signature, 'win-signature');
  assert.equal(json.platforms['linux-x86_64'], undefined);
});

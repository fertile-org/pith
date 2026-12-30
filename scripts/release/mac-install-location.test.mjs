import assert from 'node:assert/strict';
import test from 'node:test';

import { macInstallBlocked } from './mac-install-location.mjs';

test('macInstallBlocked detects translocation, DMG volumes, and outside Applications', () => {
  assert.equal(
    macInstallBlocked({
      execPath: '/private/var/folders/xx/AppTranslocation/ABC/d/Pith.app/Contents/MacOS/Pith',
      isInApplicationsFolder: false,
    }),
    true,
  );
  assert.equal(
    macInstallBlocked({
      execPath: '/Volumes/Pith 0.1.12/Pith.app/Contents/MacOS/Pith',
      isInApplicationsFolder: false,
    }),
    true,
  );
  assert.equal(
    macInstallBlocked({
      execPath: '/Users/me/Downloads/Pith.app/Contents/MacOS/Pith',
      isInApplicationsFolder: false,
    }),
    true,
  );
  assert.equal(
    macInstallBlocked({
      execPath: '/Applications/Pith.app/Contents/MacOS/Pith',
      isInApplicationsFolder: true,
    }),
    false,
  );
});

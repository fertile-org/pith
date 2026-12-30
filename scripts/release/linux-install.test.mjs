import assert from 'node:assert/strict';
import test from 'node:test';

import { DEB_PACKAGE, appVersionFromDeb } from './linux-install.mjs';

test('deb versions map back to app versions', () => {
  assert.equal(DEB_PACKAGE, 'pith');
  assert.equal(appVersionFromDeb('0.1.0~rc.10\n'), '0.1.0-rc.10');
  assert.equal(appVersionFromDeb('1.2.3'), '1.2.3');
  assert.equal(appVersionFromDeb(''), null);
  assert.equal(appVersionFromDeb('1:2.0-1ubuntu1'), null);
});

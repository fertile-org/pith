import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { mkdtemp, readFile, rm, writeFile, mkdir } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { basename, join } from 'node:path';
import { describe, it } from 'node:test';
import { promisify } from 'node:util';

import { debianPackageVersion } from './version.mjs';
import { readDebVersion, stampDebVersion } from './deb-version.mjs';

const execFileAsync = promisify(execFile);

function dpkgAvailable() {
  return execFileAsync('dpkg-deb', ['--version']).then(
    () => true,
    () => false,
  );
}

function compare(left, op, right) {
  return execFileAsync('dpkg', ['--compare-versions', left, op, right]).then(
    () => true,
    (err) => {
      if (err && err.code === 1) return false;
      throw err;
    },
  );
}

async function writeDeb(debPath, version) {
  const root = await mkdtemp(join(tmpdir(), 'deb-fixture-'));
  try {
    await mkdir(join(root, 'DEBIAN'));
    await writeFile(
      join(root, 'DEBIAN', 'control'),
      [
        'Package: pith',
        `Version: ${version}`,
        'Architecture: all',
        'Maintainer: Pith Maintainers <releases@pith.getcoppice.app>',
        'Description: test package',
        '',
      ].join('\n'),
    );
    await execFileAsync('dpkg-deb', ['--root-owner-group', '--build', root, debPath]);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
}

describe('debianPackageVersion', () => {
  it('rewrites -rc. to ~rc.', () => {
    assert.equal(debianPackageVersion('0.1.0'), '0.1.0');
    assert.equal(debianPackageVersion('0.1.0-rc.7'), '0.1.0~rc.7');
    assert.throws(() => debianPackageVersion('1.0'), /app version/);
  });
});

describe('dpkg version order', () => {
  it('orders 0.1.0~rc.7 before 0.1.0 and before a later rc', async () => {
    if (!(await dpkgAvailable())) {
      if (process.env.CI) assert.fail('dpkg is required in CI');
      return;
    }
    assert.equal(await compare('0.1.0~rc.7', 'lt', '0.1.0'), true);
    assert.equal(await compare('0.1.0', 'lt', '0.1.0~rc.7'), false);
    assert.equal(await compare('0.1.0~rc.6', 'lt', '0.1.0~rc.7'), true);
    assert.equal(await compare('0.1.0~rc.9', 'lt', '0.1.0~rc.10'), true);
    assert.equal(await compare('0.1.0', 'lt', '0.1.0-rc.7'), true);
  });
});

describe('stampDebVersion', () => {
  it('rewrites a hyphen control Version to the tilde form and keeps the file name', async () => {
    if (!(await dpkgAvailable())) {
      if (process.env.CI) assert.fail('dpkg-deb is required in CI');
      return;
    }
    const dir = await mkdtemp(join(tmpdir(), 'deb-stamp-'));
    try {
      const name = 'Pith-0.1.0-rc.7-linux-amd64.deb';
      const deb = join(dir, name);
      await writeDeb(deb, '0.1.0-rc.7');
      const result = await stampDebVersion(deb, '0.1.0-rc.7');
      assert.equal(result.rewritten, true);
      assert.equal(result.version, '0.1.0~rc.7');
      assert.equal(basename(deb), name);
      assert.equal(await readDebVersion(deb), '0.1.0~rc.7');
      assert.equal(await compare('0.1.0~rc.7', 'lt', '0.1.0'), true);
    } finally {
      await rm(dir, { recursive: true, force: true });
    }
  });

  it('leaves a final 0.1.0 package and an already-tilde rc package unchanged', async () => {
    if (!(await dpkgAvailable())) {
      if (process.env.CI) assert.fail('dpkg-deb is required in CI');
      return;
    }
    const dir = await mkdtemp(join(tmpdir(), 'deb-stamp-'));
    try {
      const finalDeb = join(dir, 'Pith-0.1.0-linux-amd64.deb');
      await writeDeb(finalDeb, '0.1.0');
      const beforeFinal = await readFile(finalDeb);
      const finalResult = await stampDebVersion(finalDeb, '0.1.0');
      assert.deepEqual(finalResult, { version: '0.1.0', rewritten: false });
      assert.deepEqual(await readFile(finalDeb), beforeFinal);

      const rcDeb = join(dir, 'Pith-0.1.0-rc.7-linux-amd64.deb');
      await writeDeb(rcDeb, '0.1.0~rc.7');
      const beforeRc = await readFile(rcDeb);
      const rcResult = await stampDebVersion(rcDeb, '0.1.0-rc.7');
      assert.deepEqual(rcResult, { version: '0.1.0~rc.7', rewritten: false });
      assert.deepEqual(await readFile(rcDeb), beforeRc);
    } finally {
      await rm(dir, { recursive: true, force: true });
    }
  });
});

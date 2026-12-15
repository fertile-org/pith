import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import {
  chmodSync,
  mkdtempSync,
  mkdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import test from 'node:test';

import {
  APT_KEYRING_PATH,
  APT_SOURCE_LINE,
  assertKeyringHasFingerprint,
  assertSigningKeyMatchesFingerprint,
  buildAptRepo,
  fingerprintsFromColonListing,
  normalizeFingerprint,
  primaryFingerprints,
  poolFilename,
  publicKeyringFingerprints,
  renderPackageEntry,
} from './apt-repo.mjs';

const RELEASE_KEY_FINGERPRINT = '8EC076AA3D42DBE5F87A1C72DEE9613C28AB06BD';
const KEYRING = fileURLToPath(new URL('../../app/src-tauri/linux/pith-archive-keyring.gpg', import.meta.url));
const SCRIPT = fileURLToPath(new URL('./apt-repo.mjs', import.meta.url));

function generateKey(gpgHome, name) {
  mkdirSync(gpgHome, { recursive: true, mode: 0o700 });
  const gen = spawnSync('gpg', ['--batch', '--homedir', gpgHome, '--gen-key'], {
    input: [
      '%no-protection',
      'Key-Type: RSA',
      'Key-Length: 2048',
      `Name-Real: ${name}`,
      'Name-Email: apt-test@example.com',
      'Expire-Date: 0',
      '%commit',
      '',
    ].join('\n'),
    encoding: 'utf8',
  });
  assert.equal(gen.status, 0, gen.stderr);
  const listed = spawnSync('gpg', ['--homedir', gpgHome, '--batch', '--with-colons', '--list-secret-keys'], {
    encoding: 'utf8',
  });
  assert.equal(listed.status, 0, listed.stderr);
  const [fingerprint] = primaryFingerprints(listed.stdout, 'sec');
  const publicKeyring = join(gpgHome, 'public.gpg');
  const exported = spawnSync('gpg', ['--homedir', gpgHome, '--batch', '--export', '--output', publicKeyring], {
    encoding: 'utf8',
  });
  assert.equal(exported.status, 0, exported.stderr);
  const secret = spawnSync('gpg', ['--homedir', gpgHome, '--batch', '--armor', '--export-secret-keys'], {
    encoding: 'utf8',
  });
  assert.equal(secret.status, 0, secret.stderr);
  return { fingerprint, publicKeyring, secretArmored: secret.stdout };
}

function makeDeb(dir, arch) {
  const root = join(dir, `pkg-${arch}`);
  mkdirSync(join(root, 'DEBIAN'), { recursive: true });
  writeFileSync(
    join(root, 'DEBIAN/control'),
    [
      'Package: pith',
      'Version: 0.0.1',
      `Architecture: ${arch}`,
      'Maintainer: Pith Apt Test <apt-test@example.com>',
      'Description: Pith test package',
      '',
    ].join('\n'),
  );
  const deb = join(dir, `pith_${arch}.deb`);
  const built = spawnSync('dpkg-deb', ['--root-owner-group', '--build', root, deb], { encoding: 'utf8' });
  assert.equal(built.status, 0, built.stderr);
  return deb;
}

test('package entries keep the Debian version and a pool path', () => {
  assert.equal(
    poolFilename('pith', '0.1.0~rc.7', 'amd64'),
    'pool/main/p/pith/pith_0.1.0~rc.7_amd64.deb',
  );
  const entry = renderPackageEntry(
    {
      Package: 'pith',
      Version: '0.1.0~rc.7',
      Architecture: 'amd64',
      Maintainer: 'Pith Maintainers <releases@pith.getcoppice.app>',
      Description: 'Local board\nSecond line',
    },
    {
      filename: 'pool/main/p/pith/pith_0.1.0~rc.7_amd64.deb',
      size: 12,
      md5: 'm',
      sha1: 's',
      sha256: 'h',
    },
  );
  assert.match(entry, /^Version: 0\.1\.0~rc\.7$/m);
  assert.match(entry, /^Architecture: amd64$/m);
  assert.match(entry, /Description: Local board\n Second line\n/);
});

test('committed keyring is a public key only', () => {
  const shown = spawnSync('gpg', ['--batch', '--show-keys', KEYRING], { encoding: 'utf8' });
  assert.equal(shown.status, 0, shown.stderr);
  assert.match(shown.stdout, /Pith Archive Signing Key <apt@pith\.getcoppice\.app>/);
  const packets = spawnSync('gpg', ['--batch', '--list-packets', KEYRING], { encoding: 'utf8' });
  assert.equal(packets.status, 0, packets.stderr);
  assert.match(packets.stdout, /public key packet/);
  assert.doesNotMatch(`${packets.stdout}\n${packets.stderr}`, /secret key/i);
  assert.deepEqual(publicKeyringFingerprints(KEYRING), [RELEASE_KEY_FINGERPRINT]);
  assertKeyringHasFingerprint(KEYRING, RELEASE_KEY_FINGERPRINT);
});

test('apt source line is amd64-only and points at the Pages host', () => {
  assert.equal(
    APT_SOURCE_LINE,
    `deb [arch=amd64 signed-by=${APT_KEYRING_PATH}] https://apt.pith.getcoppice.app stable main`,
  );
  const list = readFileSync(new URL('../../app/src-tauri/linux/pith.list', import.meta.url), 'utf8');
  assert.equal(list.trim(), APT_SOURCE_LINE);
  const script = readFileSync(new URL('../../app/src-tauri/linux/after-install.sh', import.meta.url), 'utf8');
  assert.match(script, /APP_DIR=\/usr\/lib\/Pith/);
  assert.match(script, /apt\/pith\.list/);
  assert.equal(script.includes(APT_KEYRING_PATH), true);
  assert.equal(script.includes('github.io'), false);
});

test('a throwaway key signs amd64 metadata and gpgv accepts InRelease', () => {
  const dir = mkdtempSync(join(tmpdir(), 'pith-apt-repo-'));
  const gpgHome = join(dir, 'gnupg');
  mkdirSync(gpgHome, { mode: 0o700 });
  const gen = spawnSync('gpg', ['--batch', '--homedir', gpgHome, '--gen-key'], {
    input: [
      '%no-protection',
      'Key-Type: RSA',
      'Key-Length: 2048',
      'Name-Real: Pith Apt Test',
      'Name-Email: apt-test@example.com',
      'Expire-Date: 0',
      '%commit',
      '',
    ].join('\n'),
    encoding: 'utf8',
  });
  assert.equal(gen.status, 0, gen.stderr);

  const exported = spawnSync(
    'gpg',
    ['--homedir', gpgHome, '--batch', '--armor', '--export-secret-keys'],
    { encoding: 'utf8' },
  );
  assert.equal(exported.status, 0, exported.stderr);

  const out = join(dir, 'site');
  const built = buildAptRepo({
    debPaths: [makeDeb(dir, 'amd64')],
    outDir: out,
    keyArmored: exported.stdout,
    date: new Date('2026-10-17T00:00:00Z'),
  });
  assert.deepEqual(built.architectures, ['amd64']);

  const release = readFileSync(join(out, 'dists/stable/Release'), 'utf8');
  assert.match(release, /^Origin: Pith$/m);
  assert.match(release, /^Suite: stable$/m);
  assert.match(release, /^Architectures: amd64$/m);
  const packagesPath = join(out, 'dists/stable/main/binary-amd64/Packages');
  const sha = createHash('sha256').update(readFileSync(packagesPath)).digest('hex');
  assert.match(release, new RegExp(` ${sha} \\d+ main/binary-amd64/Packages$`, 'm'));

  const verify = spawnSync(
    'gpg',
    ['--homedir', gpgHome, '--batch', '--verify', 'dists/stable/Release.gpg', 'dists/stable/Release'],
    { cwd: out, encoding: 'utf8' },
  );
  assert.equal(verify.status, 0, verify.stderr);

  const pub = join(dir, 'trust.gpg');
  spawnSync('gpg', ['--homedir', gpgHome, '--batch', '--export', '--output', pub], { encoding: 'utf8' });
  const gpgv = spawnSync('gpgv', ['--keyring', pub, 'dists/stable/InRelease'], {
    cwd: out,
    encoding: 'utf8',
  });
  assert.equal(gpgv.status, 0, gpgv.stderr);
  assert.equal(readFileSync(join(out, '.nojekyll'), 'utf8'), '');

  chmodSync(gpgHome, 0o700);
  rmSync(dir, { recursive: true, force: true });
});

test('fingerprint parsing skips subkeys and normalizes spacing', () => {
  assert.equal(normalizeFingerprint('ae0e c971'), 'AE0EC971');
  assert.deepEqual(
    fingerprintsFromColonListing('fpr:::::::::PRIMARY:\nssb:x\nfpr:::::::::SUBKEY:\n'),
    ['PRIMARY', 'SUBKEY'],
  );
  const listing = [
    'pub:u:4096:1:AAAA:1::::::scESC:',
    'fpr:::::::::PRIMARYONE:',
    'sub:u:4096:1:BBBB:1:::::e:',
    'fpr:::::::::SUBKEY:',
    'pub:u:4096:1:CCCC:1::::::scESC:',
    'fpr:::::::::PRIMARYTWO:',
    '',
  ].join('\n');
  assert.deepEqual(primaryFingerprints(listing), ['PRIMARYONE', 'PRIMARYTWO']);
});

test('keyring checks fail closed on empty, missing and multi-key keyrings', () => {
  const dir = mkdtempSync(join(tmpdir(), 'pith-apt-closed-'));
  try {
    const empty = join(dir, 'empty.gpg');
    writeFileSync(empty, '');
    assert.throws(() => assertKeyringHasFingerprint(empty, RELEASE_KEY_FINGERPRINT));
    assert.throws(() => assertKeyringHasFingerprint(join(dir, 'missing.gpg'), RELEASE_KEY_FINGERPRINT));
    writeFileSync(join(dir, 'garbage.gpg'), 'not a keyring');
    assert.throws(() => assertKeyringHasFingerprint(join(dir, 'garbage.gpg'), RELEASE_KEY_FINGERPRINT));

    const extra = generateKey(join(dir, 'extra'), 'Pith Extra Signer');
    const doubled = join(dir, 'doubled.gpg');
    writeFileSync(doubled, Buffer.concat([readFileSync(KEYRING), readFileSync(extra.publicKeyring)]));
    assert.throws(
      () => assertKeyringHasFingerprint(doubled, RELEASE_KEY_FINGERPRINT),
      /exactly one primary key, found 2/,
    );
    for (const keyring of [doubled, empty, join(dir, 'missing.gpg')]) {
      const run = spawnSync(
        process.execPath,
        [SCRIPT, 'check-keyring', '--keyring', keyring, '--fingerprint', RELEASE_KEY_FINGERPRINT],
        { encoding: 'utf8' },
      );
      assert.equal(run.status, 1, `${keyring}: ${run.stdout}${run.stderr}`);
    }
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('keyring and signing-key checks follow PITH_APT_KEY_FINGERPRINT', () => {
  const dir = mkdtempSync(join(tmpdir(), 'pith-apt-fpr-'));
  try {
    const { fingerprint, publicKeyring, secretArmored } = generateKey(join(dir, 'gnupg'), 'Pith Apt Fingerprint');
    const spaced = fingerprint.toLowerCase().replace(/(.{4})/g, '$1 ').trim();
    const secretPath = join(dir, 'key.asc');
    writeFileSync(secretPath, secretArmored, { mode: 0o600 });
    const passPath = join(dir, 'pass');
    writeFileSync(passPath, '', { mode: 0o600 });

    assertKeyringHasFingerprint(publicKeyring, spaced);
    assertSigningKeyMatchesFingerprint(secretArmored, '', spaced);
    assert.throws(() => assertKeyringHasFingerprint(publicKeyring, ''), /PITH_APT_KEY_FINGERPRINT is empty/);
    assert.throws(() => assertKeyringHasFingerprint(publicKeyring, fingerprint.slice(0, 16)), /40-character/);
    assert.throws(
      () => assertKeyringHasFingerprint(publicKeyring, 'A'.repeat(40)),
      /does not contain PITH_APT_KEY_FINGERPRINT/,
    );
    assert.throws(
      () => assertSigningKeyMatchesFingerprint(secretArmored, '', 'B'.repeat(40)),
      /does not match PITH_APT_KEY_FINGERPRINT/,
    );

    const match = spawnSync(
      process.execPath,
      [SCRIPT, 'check-keyring', '--keyring', publicKeyring, '--fingerprint', spaced],
      { encoding: 'utf8' },
    );
    assert.equal(match.status, 0, match.stderr);
    const mismatch = spawnSync(
      process.execPath,
      [
        SCRIPT,
        'check-signing-key',
        '--key',
        secretPath,
        '--passphrase-file',
        passPath,
        '--fingerprint',
        'C'.repeat(40),
      ],
      { encoding: 'utf8' },
    );
    assert.notEqual(mismatch.status, 0);
    assert.match(mismatch.stderr, /does not match PITH_APT_KEY_FINGERPRINT/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

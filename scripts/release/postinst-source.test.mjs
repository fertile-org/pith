import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

const script = readFileSync(new URL('../../app/src-tauri/linux/after-install.sh', import.meta.url), 'utf8');
const block = script.slice(script.indexOf('# BEGIN apt source'), script.indexOf('# END apt source'));
const LINE =
  'deb [arch=amd64 signed-by=/usr/share/keyrings/pith-archive-keyring.gpg] https://apt.pith.getcoppice.app stable main\n';

function install(root, appDir) {
  const run = spawnSync('bash', ['-c', `ROOT=${root}\nAPP_DIR=${appDir}\n${block}`], { encoding: 'utf8' });
  assert.equal(run.status, 0, run.stderr);
}

test('postinst writes the source only when absent or still Pith\'s copy', () => {
  const root = mkdtempSync(join(tmpdir(), 'pith-postinst-'));
  try {
    const app = join(root, 'usr/lib/Pith');
    mkdirSync(join(app, 'apt'), { recursive: true });
    writeFileSync(join(app, 'apt/pith-archive-keyring.gpg'), 'key');
    writeFileSync(join(app, 'apt/pith.list'), LINE);
    const list = join(root, 'etc/apt/sources.list.d/pith.list');

    install(root, app);
    assert.equal(readFileSync(list, 'utf8'), LINE);

    const next = LINE.replace('stable', 'stable ');
    writeFileSync(join(app, 'apt/pith.list'), next);
    install(root, app);
    assert.equal(readFileSync(list, 'utf8'), next);

    writeFileSync(list, `# ${next}`);
    install(root, app);
    assert.equal(readFileSync(list, 'utf8'), `# ${next}`);

    rmSync(join(root, 'var'), { recursive: true });
    writeFileSync(list, LINE.replace('getcoppice.app', 'old.example'));
    install(root, app);
    assert.equal(readFileSync(list, 'utf8'), next);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

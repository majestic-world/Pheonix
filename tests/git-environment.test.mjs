import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtemp, mkdir, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { gitEnvironment } from './git-environment.mjs';

test('a fixture cannot configure or stage into its caller’s repository', async () => {
  const root = await mkdtemp(join(tmpdir(), 'Phoenix git isolation '));
  try {
    const caller = join(root, 'caller'), fixture = join(root, 'fixture');
    await Promise.all([mkdir(caller), mkdir(fixture)]);
    const run = (cwd, env, ...args) => execFileSync('git', args, { cwd, env, encoding:'utf8', windowsHide:true }).trim();
    const clean = gitEnvironment(root);
    run(caller, clean, 'init', '-q');
    const outside = join(caller, 'external.config');
    await writeFile(outside, '# untouched\n');
    const isolated = gitEnvironment(root, { ...clean, GIT_DIR:join(caller,'.git'), GIT_WORK_TREE:caller,
      GIT_INDEX_FILE:join(caller,'.git','index'), GIT_CONFIG:outside });
    run(fixture, isolated, 'init', '-q');
    run(fixture, isolated, 'config', 'core.hooksPath', 'fixture-hooks');
    await writeFile(join(fixture, 'local.txt'), 'fixture');
    run(fixture, isolated, 'add', '--', 'local.txt');
    assert.equal(await readFile(outside, 'utf8'), '# untouched\n');
    assert.equal(run(caller, clean, 'ls-files'), '');
    assert.equal(run(fixture, clean, 'ls-files'), 'local.txt');
    assert.equal(run(fixture, clean, 'config', '--local', 'core.hooksPath'), 'fixture-hooks');
  } finally {
    await rm(root, { recursive:true, force:true, maxRetries:5, retryDelay:100 });
  }
});

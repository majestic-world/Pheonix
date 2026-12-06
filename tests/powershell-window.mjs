import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';

// Start Phoenix in a disposable working directory before running this scenario.
export async function verifyPowerShell(computer, directory) {
  const win = await computer.window({ app: 'phoenix', title: 'Phoenix IDE' });
  await win.press('ctrl+1');
  const deadline = Date.now() + 15000;
  while (!(await win.expect('PowerShell has displayed its interactive PS prompt ending in >'))) {
    assert.ok(Date.now() < deadline, 'PowerShell prompt was not ready');
    await delay(100);
  }
  const marker = `phoenix-${crypto.randomUUID()}.txt`;
  await win.type(`[IO.File]::WriteAllText('${marker}', (Get-Location).Path)`);
  await win.press('enter');
  for (let attempt = 0; attempt < 100; attempt++) {
    const actual = await readFile(join(directory, marker), 'utf8').catch(error => {
      if (error.code !== 'ENOENT') throw error;
    });
    if (actual !== undefined) { assert.equal(actual, directory); return; }
    await delay(100);
  }
  assert.fail('PowerShell did not execute the command in the launch directory');
}

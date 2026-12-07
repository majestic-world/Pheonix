import { setTimeout as delay } from 'node:timers/promises';

export async function pressButton(window, title) {
  const deadline = Date.now() + 10000;
  do {
    const buttons = await window.find({role:'button',title});
    const button = buttons.find(item => item.title === title);
    if (button) { await button.click(); return; }
    await delay(100);
  } while (Date.now() < deadline);
  throw Error(`Button did not appear: ${title}`);
}

export async function openPowerShellTab(win) {
  await pressButton(win,'Nova aba');
  const [item]=await win.find({role:'menuitem',title:'PowerShell'});
  await item.click();
}

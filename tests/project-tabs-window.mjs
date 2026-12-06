import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { pressButton } from './window-controls.mjs';

async function until(check, description) {
  const end = Date.now() + 12000;
  do { if (await check()) return; await delay(100); } while (Date.now() < end);
  assert.fail(description);
}

export async function verifyProjectTabs(computer, executable) {
  const profile = await mkdtemp(join(tmpdir(), 'Phoenix tabs '));
  const a = join(profile, 'Alpha'), b = join(profile, 'Beta');
  await Promise.all([a,b,join(profile,'Phoenix IDE')].map(p => mkdir(p)));
  await Promise.all([writeFile(join(a,'notes.txt'),'Alpha document contents\n'),writeFile(join(b,'notes.txt'),'Beta document contents\n'),writeFile(join(profile,'Phoenix IDE','projects.json'),JSON.stringify({folders:[a,b],current:a}))]);
  const app = spawn(executable,[],{cwd:a,env:{...process.env,LOCALAPPDATA:profile},stdio:'ignore'});
  app.unref();
  const win = await computer.window({app:executable,title:'Phoenix IDE',wait:8000});
  assert.equal(win.pid,app.pid);
  const click = name => pressButton(win,name);
  const count = async name => (await win.find({role:'button',title:name})).filter(e=>e.title===name).length;
  const prompt = () => until(()=>win.expect('The central terminal shows an interactive PowerShell PS prompt ending in >'),'PowerShell did not open');
  const command = async text => {await win.type(text);await win.press('enter')};
  const marker = async (dir,file,expected) => until(async()=> (await readFile(join(dir,file),'utf8').catch(()=>''))===expected,'Wrong terminal or directory: '+file);
  try {
    await win.press('ctrl+t');await prompt();await command("[IO.File]::WriteAllText('from-shell.txt',(Get-Location).Path)");await marker(a,'from-shell.txt',a);
    await win.press('ctrl+t');await prompt();await command("$tabMarker='original'; [IO.File]::WriteAllText('first.txt',(Get-Location).Path)");await marker(a,'first.txt',a);
    await click('notes.txt');await until(()=>win.expect('Alpha document contents is visible in the main center panel, separate from the right file tree'),'File did not open in the center');
    await click('notes.txt');assert.equal(await count('Arquivo: notes.txt'),1);
    await win.press('ctrl+t');await prompt();await command("[IO.File]::WriteAllText('second.txt',(Get-Location).Path)");await marker(a,'second.txt',a);
    await click('Arquivo: notes.txt');await click('Projeto: Beta');await until(async()=>await count('Arquivo: notes.txt')===0,'File tab leaked to Beta');assert.equal(await count('Sessão 1: PowerShell'),0);
    await click('notes.txt');await until(()=>win.expect('Beta document contents is visible in the main center panel'),'Wrong document in Beta');
    const [filter] = await win.find({role:'textfield',title:'Filtrar nas pastas abertas'});await filter.click();await win.press('ctrl+t');await prompt();await command("[IO.File]::WriteAllText('cwd.txt',(Get-Location).Path)");await marker(b,'cwd.txt',b);
    await click('Projeto: Alpha');await until(()=>win.expect('Alpha document contents is visible in the main center panel'),'Active file tab not restored');
    await click('Sessão 2: PowerShell');await command("[IO.File]::WriteAllText('restored.txt',$tabMarker)");await marker(a,'restored.txt','original');
    await click('Fechar aba 3');await until(async()=>await count('Arquivo: notes.txt')===0,'Closing the inactive document did not remove it');
    await click('Projeto: Beta');await prompt();assert.equal(await count('Arquivo: notes.txt'),1);
    await click('Nova aba PowerShell');await prompt();await command("[IO.File]::WriteAllText('plus.txt',(Get-Location).Path)");await marker(b,'plus.txt',b);
    return 'Two isolated projects, Ctrl+T from the chooser, shell, document and filter, +, duplicate-file reuse, inactive close and live shell restoration';
  } finally {
    const [close]=await win.find({role:'button',title:'Fechar'});await close.press();
    const dialog=await computer.window({app:executable,title:'Sair do Phoenix e encerrar estas sessões?',wait:2000}).catch(()=>null);
    if(dialog){const [yes]=await dialog.find({role:'button',title:'Sim'});await yes.press();}
  }
}

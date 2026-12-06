import assert from 'node:assert/strict';
import { spawn, execFileSync } from 'node:child_process';
import { mkdir, mkdtemp, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';

// Reference Windows layout at 100% DPI. The timed path uses visible pixels, not the agent's UI round trip.
export async function measureInteraction(computer, executable) {
  const profile=await mkdtemp(join(tmpdir(),'PhoenixBench-')), directory=join(profile,'repo');await mkdir(directory);
  const git=(...args)=>execFileSync('git',args,{cwd:directory,windowsHide:true,stdio:'pipe'});
  git('init','-b','main');git('config','user.name','Phoenix benchmark');git('config','user.email','bench@example.invalid');git('config','commit.gpgsign','false');
  const file=join(directory,'large.txt');const lines=prefix=>Array.from({length:10000},(_,i)=>`${prefix} ${i}\n`).join('');await writeFile(file,lines('before'));git('add','large.txt');git('commit','-m','base');await writeFile(file,lines('after'));
  const app=spawn(executable,[],{cwd:directory,env:{...process.env,LOCALAPPDATA:profile},stdio:'ignore'});app.unref();
  const win=await computer.window({app:executable,title:'Phoenix IDE',wait:8000});assert.equal(win.pid,app.pid);await win.screenshot({silent:true});
  const expect=async condition=>{const end=Date.now()+10000;while(!(await win.expect(condition))){assert.ok(Date.now()<end,condition);await delay(100)}};
  try{
    await expect('Git review identifies the main branch');await win.click(54,172);await expect('Working M large.txt is visible');await win.click(85,274);await expect('diff shows large.txt and a hunk with 10000 lines');
    const echo='Clear-Host; $e=[char]27; [Console]::Write("${e}[H${e}[48;2;255;0;0mR  ${e}[0m"); while($true){$k=[Console]::ReadKey($true).KeyChar; $b=if($k -eq "g"){"0;255;0"}else{"255;0;0"}; [Console]::Write("${e}[H${e}[48;2;${b}m${k}  ${e}[0m") }';
    const load='Clear-Host; $e=[char]27; $i=0; while($true){[Console]::Write("${e}[H${e}[48;2;255;0;0mR  ${e}[0m${e}[2;1H" + ("x"*120) + $i++); Start-Sleep -Milliseconds 50}';
    for(let i=0;i<4;i++){await win.press('ctrl+1');await expect('a PowerShell prompt with PS and directory appears below the diff');await win.type(i===0?echo:load);await win.press('enter');await expect('a small red R is visible at the top of the terminal grid');}
    await win.click(50,99);await win.click(200,615);await expect('first PowerShell tab selected, red R below the large diff');
    const args=['-NoProfile','-File','tests/window-timing.ps1','-Mode','Interaction','-Executable',executable,'-Directory',directory,'-ProfileRoot',profile,'-TargetPid',String(app.pid),'-CellX','25','-CellY','536','-Tab1X','49','-Tab2X','177','-TabY','67','-Samples','20'];
    const timing=JSON.parse(execFileSync('pwsh',args,{encoding:'utf8',windowsHide:true}));assert.ok(timing.samples.length===40&&timing.switch_ms.length===40);
    const tree=JSON.parse(execFileSync('pwsh',['-NoProfile','-Command',`$all=@(Get-CimInstance Win32_Process);$ids=@(${app.pid});do{$more=@($all|Where-Object {$_.ParentProcessId -in $ids -and $_.ProcessId -notin $ids}|ForEach-Object ProcessId);$ids+=$more}while($more.Count);@(Get-Process -Id $ids|Select-Object ProcessName,PrivateMemorySize64)|ConvertTo-Json -Compress`],{encoding:'utf8',windowsHide:true}));
    return {timing,tree};
  }finally{const [close]=await win.find({role:'button',title:'Fechar'});await close.press();const dialog=await computer.window({app:executable,title:'Exit Phoenix and stop these sessions?',wait:2500}).catch(()=>null);if(dialog){const [yes]=await dialog.find({role:'button',title:'Sim'});await yes.press();}}
}

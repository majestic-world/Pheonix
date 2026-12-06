import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { mkdir, mkdtemp, readFile, readdir, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { setTimeout as delay } from 'node:timers/promises';

async function until(check, label, ms = 15000) {
  const end = Date.now() + ms;
  do { const result = await check(); if (result) return result; await delay(50); } while (Date.now() < end);
  throw Error(`Not observed: ${label}`);
}

// By default no grant is accepted: seed only the isolated fixture profile while Phoenix is stopped.
// With manualGrant:true a human must click the native confirmation in the fixture window.
export async function verifyAgentAccess(computer, executable, {manualGrant = false} = {}) {
  assert.equal(process.platform, 'win32');
  executable = resolve(executable);
  const root = await mkdtemp(join(tmpdir(), 'Phoenix access '));
  const profile = join(root,'profile'), settings = join(profile,'Phoenix IDE','projects.json');
  const project = join(root,'workspace'), trace = join(root,'trace'), fixture = join(root,'omp.exe');
  const system = process.env.SystemRoot, system32 = join(system,'System32');
  const env = {SystemRoot:system, WINDIR:system, ComSpec:join(system32,'cmd.exe'), PATH:system32,
    LOCALAPPDATA:profile, APPDATA:profile, USERPROFILE:profile, TEMP:root, TMP:root, PHOENIX_ACCESS_TRACE:trace};
  let app, closed, win;
  const start = async () => {
    app = spawn(executable, [], {cwd:root,env,stdio:'ignore'});
    closed = new Promise(done => app.once('close',done));
    await new Promise((ok,fail)=>{ app.once('spawn',ok); app.once('error',fail); });
    win = await until(async () => {
      const w = (await computer.windows({title:'Phoenix IDE'})).find(w=>w.pid === app.pid);
      return w && computer.window(w.id);
    }, 'isolated Phoenix window');
  };
  const stop = async () => {
    if (app?.pid && app.exitCode === null && app.signalCode === null) {
      execFileSync(join(system32,'taskkill.exe'), ['/pid',String(app.pid),'/t','/f'], {windowsHide:true,stdio:'ignore'});
    }
    if (closed) await closed;
    app = closed = win = undefined;
  };
  const find = async (title,role) => (await win.find({title,...(role && {role})})).find(e=>e.title === title);
  const get = (title,role) => until(()=>find(title,role),title);
  const click = async (title,role) => (await get(title,role)).click();
  const prefs = async () => JSON.parse(await readFile(settings,'utf8'));
  const logged = async () => (await readdir(trace)).filter(f=>f.endsWith('.json'));
  const observeChild = async (action, args) => {
    const before = new Set(await logged());
    await action();
    const files = await until(async () => {
      const fresh = (await logged()).filter(name=>!before.has(name));
      return fresh.length && fresh;
    }, `dummy launch: ${JSON.stringify(args)}`);
    assert.equal(files.length,1);
    assert.deepEqual(JSON.parse(await readFile(join(trace,files[0]),'utf8')), args);
    if (args.includes('acp')) await until(async ()=>(await readdir(trace)).includes(files[0].replace('.json','.ready')), 'ACP session established');
  };
  const openOmp = async () => {
    if (!await find('Abrir Oh My Pi','button')) await click('Nova sessão','button');
    await click('Abrir Oh My Pi','button');
  };
  const settingsPage = () => click('Preferências','button');
  const toggle = () => click('Acesso completo: Oh My Pi');
  const full = ['--approval-mode','yolo'];
  try {
    await Promise.all([mkdir(join(profile,'Phoenix IDE'),{recursive:true}), mkdir(trace), mkdir(project)]);
    const csc = join(system,'Microsoft.NET','Framework64','v4.0.30319','csc.exe');
    execFileSync(csc, ['/nologo','/target:exe',`/out:${fixture}`,'/reference:System.Web.Extensions.dll',fileURLToPath(new URL('./fixtures/agent-access.cs',import.meta.url))], {cwd:root,windowsHide:true});
    await writeFile(settings,JSON.stringify({folders:[project],current:project,programs:Array(5).fill(fixture)}));
    await start();
    await observeChild(openOmp, []);
    await settingsPage();
    for (const name of ['Claude Code','Codex','Oh My Pi','OpenCode']) await get(`Acesso completo: ${name}`);
    const original = await readFile(settings,'utf8');
    const children = await logged();
    await toggle(); await get('Ativar acesso completo','button'); await click('Cancelar','button');
    await until(async()=>!(await find('Ativar acesso completo','button')), 'grant dialog dismissed');
    assert.equal(await readFile(settings,'utf8'), original, 'cancel must not write any preferences');
    assert.deepEqual(await logged(), children, 'cancel must not launch another child');
    await click('Chat'); await observeChild(openOmp,['acp']); await get('Acesso: padrão do agente');
    await settingsPage(); await click('Terminal');
    if (manualGrant) {
      await toggle(); await get('Ativar acesso completo','button');
      // Intentionally no automated click, keystroke or callback to approve a grant.
      await until(async()=> (await prefs()).full_access_agents?.join(',') === 'omp','human confirmation in fixture window',120000);
    }
    await stop();
    if (!manualGrant) await writeFile(settings,JSON.stringify({...await prefs(),full_access_agents:['omp']}));
    await start();
    assert.deepEqual((await prefs()).full_access_agents,['omp']);
    await observeChild(openOmp,full);
    await settingsPage(); await click('Chat'); await observeChild(openOmp,['acp',...full]);
    await get('Chat 2: Oh My Pi'); await click('Acesso: completo');
    await observeChild(()=>click('Padrão do agente'),['acp']);
    await get('Chat 3: Oh My Pi'); await get('Acesso: padrão do agente');
    assert.deepEqual((await prefs()).full_access_agents,[]);
    await click('Chat 2: Oh My Pi'); await get('Acesso: completo');
    await settingsPage(); await click('Terminal'); await observeChild(openOmp,[]);
    assert.deepEqual(await readdir(project),[]);
    return {enable:manualGrant?'human-confirmed':'seeded while stopped',settingsCancel:true,terminal:true,chat:true,quickSwitch:true};
  } catch (error) {
    if (win) error.message += `\n${await win.ax().catch(()=> 'Janela indisponível')}`;
    throw error;
  } finally {
    try { await stop(); } finally { await rm(root,{recursive:true,force:true,maxRetries:5,retryDelay:150}); }
  }
}

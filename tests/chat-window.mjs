import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { copyFile, mkdtemp, mkdir, readFile, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { setTimeout as delay } from 'node:timers/promises';

async function until(check, label) {
  const end = Date.now() + 15000;
  do { const value = await check(); if (value) return value; await delay(50); } while (Date.now() < end);
  throw Error(`Not observed: ${label}`);
}

export async function clipboardFixture(args, action) {
  const helper = spawn('powershell.exe',['-NoProfile','-STA','-ExecutionPolicy','Bypass','-File',resolve('tests/fixtures/chat-clipboard.ps1'),...args],{windowsHide:true,stdio:['pipe','pipe','pipe']});
  let error = '';
  helper.stderr.on('data',chunk=>{ error += chunk; });
  helper.stdin.on('error', chunk=>{ error += chunk.message; });
  const closed = new Promise((ok,fail)=>{ helper.once('close',ok); helper.once('error',fail); });
  const lines = createInterface({input:helper.stdout})[Symbol.asyncIterator]();
  try {
    assert.equal((await lines.next()).value,'ready',error || 'clipboard fixture did not start');
    await action(async (command, reply) => {
      helper.stdin.write(`${command}\n`);
      assert.equal((await lines.next()).value,reply,error || 'clipboard fixture stopped');
    });
  } finally {
    helper.stdin.end('quit\n');
    assert.equal(await closed,0,error);
  }
}

export function pasteFixture(win, color, visible) {
  return clipboardFixture([],async command => {
    await command(color,'image');
    await win.press('ctrl+v'); await visible();
  });
}

// The GPUI list is virtual; UIA bounds are on the desktop, whereas window input
// uses the last captured PNG's coordinates (including any capture downscaling).
function chatHover(win, find, get, marker, pid) {
  const capture = async () => {
    const shot = await win.screenshot({silent:true});
    assert.ok(!shot.covered,'uncover the isolated Phoenix test window');
    return shot;
  };
  const box = async (node, shot) => {
    const r = await node.bounds(), w = win.bounds;
    const sx = shot.width/w.width, sy = shot.height/w.height;
    return {x:(r.x-w.x)*sx, y:(r.y-w.y)*sy, width:r.width*sx, height:r.height*sy};
  };
  const center = r => [Math.round(r.x+r.width/2),Math.round(r.y+r.height/2)];
  const field = 'Mensagem ao agente';
  const locate = async title => {
    const shot = await capture();
    const chat = await box(await get('Conversa com o agente'),shot);
    const composer = await box(await get(field),shot);
    const viewport = {x:chat.x,y:chat.y,width:chat.width,height:composer.y-chat.y};
    const at = async () => {
      const node = await find(title);
      if (!node) return;
      const r = await box(node,shot), [x,y] = center(r);
      if (r.width > 0 && r.height > 0 && (title===field ||
          (x>=viewport.x && x<viewport.x+viewport.width && y>=viewport.y && y<composer.y))) return r;
    };
    let rect = await at();
    if (!rect) {
      const [x,y] = center(viewport);
      await win.scroll(x,y,{dy:-Math.round(3*viewport.height)});
      await until(async () => {
        rect = await at();
        if (!rect) await win.scroll(x,y,{dy:Math.max(50,Math.round(viewport.height/3))});
        return rect;
      },`visible transcript row: ${title}`);
    }
    return rect;
  };
  const hover = async title => { await win.move(...center(await locate(title))); };
  const buttons = async () => (await win.find({role:'button',limit:128})).filter(n=>['Copiar prompt','Copiar resposta final','Copiar mensagem'].includes(n.title));
  const hidden = async target => {
    await hover(target);
    await until(()=>win.expect('No copy icon (two overlapping sheets) is visible anywhere in the chat transcript, including beside the prompt, assistant messages and activity rows. Ignore toolbar icons outside the transcript.'),`no copy icon over ${target}`);
  };
  const copy = async (target,label,text) => {
    const rect = await locate(target);
    await hover(field);
    const before = await capture();
    await win.move(...center(rect));
    await until(()=>win.expect(`Exactly one copy icon (two overlapping sheets) is visible in the chat transcript, attached to ${target==='Sua mensagem'?'the user prompt bubble':'the final assistant answer'}, not to any other message or activity.`),`${label} painted on hover`);
    const visible = (await buttons()).filter(b=>b.title===label);
    let clickCopy;
    if (visible.length) {
      assert.deepEqual(visible.map(b=>b.title),[label],`only the hovered ${target} can be copied`);
      assert.ok(visible[0].enabled);
      clickCopy = () => visible[0].click();
    } else {
      // Some UIA bridges omit paint-only hover controls. Click the actual icon
      // revealed inside this surface, not a hardcoded layout offset.
      const after = await capture();
      const point = JSON.parse(execFileSync('powershell.exe',['-NoProfile','-ExecutionPolicy','Bypass','-File',resolve('tests/fixtures/chat-hover-point.ps1'),
        before.path,after.path,...[rect.x,rect.y,rect.width,rect.height].map(n=>String(Math.round(n)))],{encoding:'utf8',windowsHide:true}));
      clickCopy = () => win.click(point[0],point[1]);
    }
    await clipboardFixture(['-Expected64',Buffer.from(text).toString('base64'),'-Marker',marker,'-SourcePid',String(pid)],clickCopy);
  };
  const settledPatch = async (title, footerTitle, comparison) => {
    const shot = await capture();
    const chat = await box(await get('Conversa com o agente'),shot);
    const footer = await box(await get(footerTitle),shot);
    // The plan is above the composer. A virtual header can exist in UIA while
    // its code lines are clipped by the transcript's bottom edge.
    const viewport = {...chat,height:footer.y-chat.y};
    const [x,y] = center(viewport);
    const scrollToTail = () => win.scroll(x,y,{dy:Math.max(1,Math.round(2*viewport.height))});
    await get(title); // The fixture now holds this final patch at the tail.
    await scrollToTail();
    let bounds;
    try {
      await until(async () => {
        const header = await find(title);
        bounds = header && await box(header,shot);
        if (!bounds || !bounds.height || bounds.y < chat.y || bounds.y+3*bounds.height > footer.y) {
          await scrollToTail();
          return false;
        }
        return win.expect(comparison,{threshold:0.9});
      },`visible settled patch: ${title}`);
    } catch (error) {
      error.message += `\nHeader ${JSON.stringify(bounds)}, viewport ${JSON.stringify(viewport)}, screenshot ${(await capture()).path}`;
      throw error;
    }
  };
  return {hidden,copy,settledPatch};
}

// Replay a real ACP handshake offline, including a burst, a declined permission and cancellation.
export async function verifyChat(computer, executable, inspect, {images=false, completions=false, effortOnly=false, burstCancel=false, tracker=false, codexRecovery=false, acpRecovery=false}={}) {
  const root = await mkdtemp(join(tmpdir(), 'Phoenix chat '));
  const profile = join(root, 'profile'), project = join(root, 'workspace');
  const settings = join(profile, 'Phoenix IDE', 'projects.json');
  const shim = join(root, 'fixture.cmd'), trace = join(root, 'wire.jsonl');
  const marker = `amostra-${randomUUID().slice(0,18)}`;
  const prompt = `Como funciona o **chat nativo**? ${marker}`;
  const answer = `O **chat nativo** organiza ${marker}.\n\nConsulte o \`modelo\` para ${marker}.`;
  await Promise.all([mkdir(join(profile,'Phoenix IDE'),{recursive:true}), mkdir(project)]);
  if (completions) {
    await mkdir(join(project,'docs'));
    await writeFile(join(project,'docs','guia rápido.md'),'');
  }
  const fixture = codexRecovery ? 'tests/fixtures/chat-codex.mjs' : 'tests/fixtures/chat-acp.mjs';
  await writeFile(shim, `@echo off\r\nnode.exe "${resolve(fixture)}" %*\r\n`);
  await writeFile(settings, JSON.stringify({folders:[project],current:project,agent_chat:tracker || codexRecovery || acpRecovery,programs:[null,codexRecovery ? shim : process.env.ComSpec,null,shim]}));
  const isolatedExe = join(root, 'phoenix.exe');
  await copyFile(executable, isolatedExe);
  const app = spawn(isolatedExe, [], {cwd:project,env:{...process.env,LOCALAPPDATA:profile,PHOENIX_CHAT_TRACE:trace,PHOENIX_CHAT_ANSWER:answer,PHOENIX_CHAT_BURST:burstCancel?'1':'0'},stdio:'ignore'});
  const exited = new Promise(resolve => app.once('exit',resolve));
  let win;
  try {
    win = await until(async () => {
      const found = (await computer.windows({title:'Phoenix IDE'})).find(w => w.pid === app.pid);
      return found && computer.window(found.id);
    }, 'test window');
    const find = async (title, role) => {
      const activity = /^(Expandir|Recolher) (Ferramenta|Raciocínio)$/.test(title);
      const nodes = await win.find(activity ? {role:'button',limit:128} : {title, ...(role && {role})});
      return nodes.find(e => e.title === title || (activity && e.title?.startsWith(`${title}: `)));
    };
    const get = title => until(()=>find(title),title);
    const click = async title => (await get(title)).click();
    const frames = async () => (await readFile(trace,'utf8').catch(()=>'' )).split('\n').slice(0,-1).map(l=>JSON.parse(l));
    if (acpRecovery) {
      await click('Abrir Oh My Pi'); await get('Chat 1: Oh My Pi');
      await imageRecovery('Modelo local: Venice · DeepSeek',2);
      return {rpcRejectionRetainedImages:true,disconnectedDraftRecovered:true};
    }
    if (codexRecovery) {
      const starts = async () => (await frames()).filter(f=>f.method==='turn/start');
      await click('Abrir Codex'); await get('Modelo: Visão local');
      await click('Mensagem ao agente'); await win.type('Revisar imagem /ch'); await click('/check');
      await clipboardFixture([], async command => {
        const composer = await get('Mensagem ao agente');
        await composer.click(); await composer.press('end');
        await command('page','text'); await composer.press('ctrl+v');
        await until(async () => (await win.ax()).includes('Papel: button'), 'plain page context in draft');
      });
      await pasteFixture(win,'amber',()=>get('Remover imagem #1'));
      await click('Enviar');
      await get('Cancelar envio');
      assert.equal(await find('Sua mensagem'),undefined);
      await until(async()=>(await starts()).length===1,'first turn requested');
      await writeFile(`${trace}.reject-turn`,'');
      await until(async()=>(await get('Enviar')).enabled,'Codex unlocked the rejected draft');
      assert.equal(await find('Sua mensagem'),undefined);
      await get('Remover imagem #1');
      await click('Enviar'); await get('Cancelar envio');
      const attempts = await until(async()=>{const rows=await starts(); return rows.length===2 && rows;},'second turn requested');
      const input = attempts[0].params.input;
      assert.deepEqual(input.map(p=>p.type),['text','image','skill']);
      assert.equal(input[0].text.replaceAll('\r\n','\n'),'Revisar imagem $check Elemento: button $page\nPapel: button');
      assert.deepEqual(input[2],{type:'skill',name:'check',path:'local/check/SKILL.md'});
      assert.equal(Buffer.from(input[1].url.split(',')[1],'base64').readUInt32BE(16),96);
      assert.deepEqual(attempts[1].params.input,input,'retry must preserve original bytes and interleaved text');
      await win.press('ctrl+t'); await get('Sessão 2: PowerShell');
      const terminalMarker = async name => {
        await win.type(`[IO.File]::WriteAllText('${name}.txt','terminal')`); await win.press('enter');
        await until(async()=>(await readFile(join(project,`${name}.txt`),'utf8').catch(()=>''))==='terminal',`terminal kept focus: ${name}`);
      };
      await terminalMarker('before');
      await writeFile(`${trace}.accept-turn`,'');
      // Closure is ordered after SendAccepted and completion in the chat's event queue.
      await until(()=>win.expect('The inactive Codex chat tab shows its encerrada badge while the PowerShell terminal is still visible.'),'background acceptance processed');
      await terminalMarker('after');
      await click('Chat 1: Codex'); await get('Sua mensagem'); await get('Resposta final');
      assert.equal(await find('Remover imagem #1'),undefined);
      return {draftAndImageRecovered:true,backgroundAcceptanceKeptFocus:true};
    }
    if (tracker) {
      await click('Abrir Oh My Pi');
      await get('Modelo local: Venice · DeepSeek');
      assert.equal(await find('Tarefas: 0/0'),undefined,'no empty tracking panel');
      await click('Mensagem ao agente'); await win.type('Acompanhar revisão local'); await win.press('enter');
      await get('Tarefas: 1/3'); await get('Revisar parser · Em andamento');
      await get('Subagentes: 1 em execução');
      const workerRow = async state => (await win.ax()).split('\n').some(line=>line.includes('Audit · '+state));
      await until(()=>workerRow('Em andamento'),'live worker row');
      if (inspect) await inspect(win,'tracking-active');
      await click('Tarefas: 1/3');
      await until(async()=>!await find('Revisar parser · Em andamento'),'folded plan');
      assert.ok(await workerRow('Em andamento'),'folding tasks must not hide subagents');
      await writeFile(`${trace}.worker-visible`,'');
      await get('Tarefas: 3/3'); await get('Subagentes: 1');
      await until(()=>workerRow('Concluído'),'worker completion in the same panel');
      await click('Subagentes: 1');
      await click('Tarefas: 3/3'); await get('Validar · Concluído');
      await writeFile(`${trace}.worker-finished`,'');
      await until(async()=>!await find('Tarefas: 3/3'),'empty plan removed');
      await get('Subagentes: 1');
      return {tasksReplaced:true,workerLifecycle:true,independentCollapse:true};
    }
    await click('Abrir Codex'); await get('Sessão 1: Codex');
    await click('Preferências'); await click('Chat');
    await until(async () => JSON.parse(await readFile(settings,'utf8')).agent_chat, 'saved chat mode');
    await click('Nova sessão'); await click('Abrir Oh My Pi'); await get('Chat 2: Oh My Pi');
    if (burstCancel) {
      await get('Modelo local: Venice · DeepSeek');
      await click('Mensagem ao agente'); await win.type('Interrompa durante a saída'); await win.press('enter');
      await until(async()=>(await frames()).some(f=>f.fixture==='streaming'),'burst in flight');
      await click('Interromper');
      await until(async()=>(await frames()).some(f=>f.method==='session/cancel'),'single stop during continuous output');
      await get('Enviar');
      assert.equal((await frames()).filter(f=>f.method==='session/cancel').length,1);
      return {stoppedDuringBurst:true};
    }
    if (completions) {
      const field = await get('Mensagem ao agente');
      const prompts = async () => (await frames()).filter(f=>f.method==='session/prompt');
      await field.click(); await win.type('/conf'); await get('/config');
      await win.press('tab'); await win.press('enter'); await get('Fechar opções');
      assert.equal((await prompts()).length,0,'/config must not reach the model');
      await click('Fechar opções');
      await field.click(); await win.type('/skills'); await win.press('tab'); await win.press('enter');
      await get('/skill:revisar');
      await get('/skill:thermo-nuclear-code-quality-review');
      assert.ok(await win.expect('In the slash suggestions, the name /skill:thermo-nuclear-code-quality-review is fully readable through the final word review, with no ellipsis in the name, next to its longer description.'));
      await win.press('escape'); await win.press('backspace'); // Remove the slash left by /skills.
      await win.type('olá, use a skill /'); await get('/skill:revisar');
      assert.equal(await find('/config'),undefined,'a session setting is not an inline skill');
      await click('/skill:revisar'); await win.type('confira @guia');
      await get('docs/guia rápido.md');
      await win.press('escape');
      await until(async()=>!(await find('docs/guia rápido.md')), 'mention picker dismissed');
      await win.type(' '); await win.press('backspace');
      await get('docs/guia rápido.md'); await win.press('enter');
      assert.ok(await win.expect('In the chat input the gold skill reads "/revisar" with its slash, and the blue file reads "@docs/guia rápido.md" with its at-sign. Both are slightly heavier than the plain word confira, without a badge background, border or icon.'));
      assert.equal((await prompts()).length,0,'selecting a file must not send a turn');
      await win.type('agora'); await win.press('enter');
      const sent = await until(async ()=>(await prompts())[0], 'completed prompt reached agent');
      assert.equal(sent.params.prompt.map(p=>p.text).join(''),'olá, use a skill skill://revisar confira @\"docs/guia rápido.md\" agora');
      return {settings:true,skills:true,mentions:true};
    }
    await get('Uso de contexto não informado pelo agente');
    const selectedModel = 'Modelo local: OpenRouter · DeepSeek';
    if (effortOnly) {
      await click('Nível de pensamento: Baixo'); await get('Alto');
      assert.equal(await find('Modo Fast'),undefined,'do not offer Fast on an unsupported model');
      await win.press('escape');
    }
    await click('Modelo local: Venice · DeepSeek');
    assert.ok(await win.expect('The open model picker itself visibly shows two distinct DeepSeek choices at the same time: one marked Venice and another marked OpenRouter. Both providers are readable on their respective options, not just in the footer.'));
    if (inspect) await inspect(win, 'model-picker');
    await win.type('OpenRouter');
    await until(async () => await find('OpenRouter · DeepSeek','group') && !(await find('Venice · DeepSeek','group')) && !(await find('Atlas','group')), 'only the matching provider remains in the list');
    assert.ok(await win.expect('Inside the filtered model picker, the OpenRouter DeepSeek option is visible and neither the Venice DeepSeek option nor Atlas is listed. Ignore the current selection shown in the footer.'));
    await win.press('enter');
    const selection = await until(async () => (await frames()).find(f => f.method==='session/set_config_option' && f.params.configId==='model'), 'model selection reached provider');
    assert.equal(selection.params.value, 'openrouter/deepseek/deepseek-v3', 'provider search must preserve the full ACP model ID');
    await get(selectedModel);
    await click('Nível de pensamento: Baixo');
    await get('Alto');
    if (inspect) await inspect(win, 'effort-picker');
    if (effortOnly) assert.ok(await win.expect('The open reasoning picker has a horizontal stepped track with dots and a circular thumb, the current level and DeepSeek model above it, and a visible lightning bolt icon in its upper left corner.'));
    await click('Alto');
    await until(async () => (await frames()).some(f => f.method==='session/set_config_option' && f.params.value==='Alto'),'chosen effort reached provider');
    await get('Nível de pensamento: Alto');
    if (inspect) await inspect(win, 'effort-confirmed');
    if (effortOnly) {
      const reopen = async () => {
        if (!await find('Modo Fast')) await click('Nível de pensamento: Alto');
        await get('Modo Fast');
      };
      for (const enabled of [true,false]) {
        await reopen(); await click('Modo Fast');
        await until(async () => (await frames()).some(f => f.method==='session/set_config_option' &&
          f.params.configId==='fastMode' && f.params.value===enabled && f.params.type==='boolean'), `Fast ${enabled} reached agent`);
        await get('Nível de pensamento: Alto');
      }
      await reopen(); await click('Restaurar automático');
      await until(async () => (await frames()).some(f => f.method==='session/set_config_option' &&
        f.params.configId==='thought_level' && f.params.value==='Auto'),'reset reached agent');
      return {horizontalTrack:true,level:true,reset:true,fastEnabledAndDisabled:true,hiddenWhenUnsupported:true};
    }
    if (await find('Restaurar automático')) await win.press('escape');
    await click('Mais opções'); await click('Modo: Leitura'); await click('Plano');
    await until(async () => (await frames()).some(f => f.method==='session/set_config_option' && f.params.value==='Plano'),'advanced option reached provider');
    await click('Fechar opções');
    const send = async (text, button=false) => { const field=await get('Mensagem ao agente'); await field.click(); await win.type(text); if(button) await click('Enviar'); else await win.press('enter'); };
    const start = performance.now();
    await send(prompt, true);
    const tool = () => find('Expandir Ferramenta');
    const description = async () => (await tool())?.title ?? '';
    await until(async () => (await description()).includes('Em andamento'), 'live tool start before its result');
    const burstMs = Math.round(performance.now()-start);
    const liveClock = async () => (await win.ax()).match(/Trabalhando há (\d+)s/);
    await until(async () => Number((await liveClock())?.[1]) >= 1, 'clock advances during provider silence');
    assert.ok(await win.expect('While the agent is working, the chat composer footer visibly identifies the current model as DeepSeek and its provider as OpenRouter.'));
    assert.equal(await find('Mensagem do agente','group'), undefined, 'dot-only updates must not add assistant headers before any actual reply');
    await get('Contexto usado: 35% · 175.000 / 500.000 tokens');
    if (inspect) await inspect(win, 'live');
    await writeFile(`${trace}.tool`, '');
    await until(async () => (await description()).includes('Concluído'), 'tool completion within the same turn');
    await until(async () => (await win.ax({all:true})).includes('A leitura começou.') || await win.expect('A resposta do agente já exibe o texto “A leitura começou.”'), 'partial response visible before the next frame');
    const hover = chatHover(win,find,get,marker,app.pid);
    await hover.hidden('Mensagem do agente');
    await writeFile(`${trace}.partial`, '');
    await get('Negar uma vez: Recusar teste');
    assert.ok(await win.expect('In the permission card before answering, the operation heading is readable through its last word DESTINO.json, not cut off with an ellipsis.'));
    await click('Expandir Ferramenta'); await get('Recolher Ferramenta');
    await click('Expandir Raciocínio'); await get('Recolher Raciocínio');
    assert.ok(!(await frames()).some(f => f.id==='approval' && f.result),'permission must wait for user');
    await click('Recolher Raciocínio'); await click('Recolher Ferramenta');
    await click('Negar uma vez: Recusar teste');
    await until(async () => !(await find('Interromper')), 'first turn finished');
    await get('Contexto usado: 4% · 19.173 / 500.000 tokens');
    if (inspect) await inspect(win, 'context-updated');
    const receipt = await until(async () => (await win.ax()).match(/Trabalhou por \d+s/)?.[0], 'elapsed receipt');
    assert.equal(await tool(), undefined, 'finished activity collapses without hiding the answer');
    await click(receipt); await get('Expandir Ferramenta'); await get('Expandir Raciocínio');
    await hover.hidden('Mensagem ao agente');
    await hover.copy('Sua mensagem','Copiar prompt',prompt);
    await hover.hidden('Mensagem do agente');
    await hover.copy('Resposta final','Copiar resposta final',answer);
    for (const row of [receipt,'Conferir o exemplo · Concluído','Expandir Ferramenta','Expandir Raciocínio','Uso de tokens']) await hover.hidden(row);
    assert.equal((await get('Enviar')).enabled, false, 'clearing the submitted draft disables send');
    await get(selectedModel);
    if (inspect) await inspect(win, 'finished');
    await until(async () => (await frames()).some(f=>f.id==='approval' && f.result?.outcome?.optionId==='deny'),'declined response');
    await send('Interromper este turno');
    await until(async () => (await frames()).filter(f=>f.method==='session/prompt').length===2,'second turn');
    const activeThought = () => find('Recolher Raciocínio');
    await until(async () => (await activeThought())?.title?.includes('cabeçalho do catálogo'), 'first public thought fragment before any follow-up');
    await writeFile(`${trace}.first-thought`,'');
    await until(async () => {
      const {title} = await activeThought() ?? {};
      return title?.includes('comparar os itens') && await win.expect('The same expanded live reasoning visibly includes both “Conferindo o cabeçalho do catálogo e os preços.” and “Depois vou comparar os itens.”');
    }, 'original thought stays open across background updates');
    await writeFile(`${trace}.continued-thought`,'');
    await get('Recolher alteração: prices.js');
    assert.ok(await win.expect('The live prices.js diff visibly contains the literal source lines const price = 12; and const total = price * 2;'));
    await writeFile(`${trace}.write-preview`,'');
    await get('Expandir alteração: prices.js');
    assert.ok(await win.expect('Even with prices.js collapsed the added lines including const price = 12; are still visible below its header.'));
    if (inspect) await inspect(win, 'compact-patch');
    await writeFile(`${trace}.settled-preview`,'');
    await get('Recolher alteração: catalog.js');
    assert.ok(await win.expect('The open catalog.js code change shows the literal proposed line “const next = 2;”, before the tool result.'));
    await writeFile(`${trace}.edit-input`,'');
    await hover.settledPatch(`Expandir alteração: ${join(project,'catalog.js')}`, 'Tarefas: 0/1',
      'Both rows under the collapsed catalog.js header are visible together: the minus row contains “2|const prior = 1;” and the plus row contains “2|const next = 2;”. The 2| in each row is the provider’s source-line number.');
    await writeFile(`${trace}.edit-result`,'');
    await click('Interromper');
    await until(async () => (await frames()).some(f => f.method==='session/cancel'),'cancel reached provider');
    await until(async () => !(await liveClock()) && !(await find('Interromper')), 'cancellation freezes the second clock');
    await get(receipt);
    async function imageRecovery(selectedModel, recoveredTabId) {
      const prompts = async () => (await frames()).filter(f=>f.method==='session/prompt');
      const prior = (await prompts()).length;
      await get(selectedModel);
      const field = await get('Mensagem ao agente');
      await field.click(); await win.type(' depois'); await win.press('home');
      await pasteFixture(win,'amber',()=>get('Remover imagem #1'));
      await win.type(' entre '); await pasteFixture(win,'blue',()=>get('Remover imagem #2'));
      await click('Remover imagem #2');
      await field.click(); await win.press('end');
      await pasteFixture(win,'blue',()=>get('Remover imagem #3'));
      if (inspect) await inspect(win,'images');
      await writeFile(`${trace}.hold-model`,'');
      await click(selectedModel); await win.type('Atlas'); await win.press('enter');
      await until(async()=>(await frames()).some(f=>f.method==='session/set_config_option' && f.params.value==='atlas'),'pending Atlas selection');
      await click('Enviar'); await get('Cancelar envio');
      assert.equal((await prompts()).length,prior,'no prompt before model confirmation');
      await writeFile(`${trace}.reject-model`,'');
      await until(async()=>(await get('Enviar')).enabled,'effective ACP model changed back without losing draft');
      await get(selectedModel); await get('Remover imagem #1'); await get('Remover imagem #3');
      assert.equal((await prompts()).length,prior,'overridden model must reject this attempt');
      await click('Enviar');
      const sent = await until(async ()=>(await prompts())[prior], 'image prompt');
      await get('Contexto usado: 6% · 30.000 / 500.000 tokens'); await get('Cancelar envio');
      await writeFile(`${trace}.reject-image`,'');
      await until(async()=>(await get('Enviar')).enabled,'image draft unlocked after session/prompt error');
      await get('Remover imagem #1'); await get('Remover imagem #3');
      assert.equal(await find('Imagem #3','image'),undefined,'refused image never appears in the transcript');
      if (!prior) assert.equal(await find('Sua mensagem'),undefined);
      await click('Enviar'); await get('Interromper');
      const retried = await until(async ()=>(await prompts())[prior+1], 'retry with the retained images');
      assert.deepEqual(retried.params.prompt,sent.params.prompt,'retry preserves text order and exact media');
      const parts = retried.params.prompt.filter(p=>p.type!=='text'||p.text.trim());
      assert.deepEqual(parts.map(p=>p.type), ['image','text','image']);
      assert.match(parts[1].text,/entre\s+depois/);
      assert.deepEqual([parts[0],parts[2]].map(p=>[p.mimeType,Buffer.from(p.data,'base64').readUInt32BE(16)]),[['image/png',96],['image/png',64]]);
      assert.equal(await find('Remover imagem #3'),undefined,'sent previews no longer editable');
      await click('Interromper');
      await until(async()=>!(await find('Interromper')),'mixed image turn cancelled');
      await (await get('Mensagem ao agente')).click();
      await win.type('x'); await win.press('backspace');
      await pasteFixture(win,'amber',()=>get('Remover imagem #1'));
      await click('Enviar');
      const only = await until(async ()=>(await prompts())[prior+2], 'image-only prompt');
      assert.deepEqual(only.params.prompt.map(p=>p.type),['image']);
      await click('Recuperar rascunho em novo chat'); await get(`Chat ${recoveredTabId}: Oh My Pi`);
      await get('Modelo local: Venice · DeepSeek'); await get('Acesso: padrão do agente');
      await get('Remover imagem #1');
      assert.equal((await prompts()).length,prior+3,'reopening does not submit or inherit acceptance');
      assert.equal(await find('Sua mensagem'),undefined);
      await click('Enviar'); await get('Interromper'); await get('Sua mensagem');
      const recovered = await until(async ()=>(await prompts())[prior+3], 'manual image-only retry in the new chat');
      assert.deepEqual(recovered.params.prompt,only.params.prompt);
      await click('Interromper');
    }
    if (images) await imageRecovery(selectedModel,3);
    await click('Preferências'); await click('Terminal');
    await click('Nova sessão'); await click('Abrir Codex'); await get(`Sessão ${images ? 4 : 3}: Codex`); await get('Chat 2: Oh My Pi');
    return {deltas:1000,burstToActionableMs:burstMs,permission:'declined',cancelled:true};
  } catch (error) {
    if (win && inspect) await inspect(win);
    if (win) error.message += `\n${await win.ax()}`;
    throw error;
  } finally {
    if(app.exitCode===null) app.kill();
    await exited;
    // Node retries locked fixture files while ConPTY and the copied executable are released.
    execFileSync('node.exe', ['-e', "require('fs').rmSync(process.argv[1],{recursive:true,force:true,maxRetries:12,retryDelay:150})", root], {windowsHide:true});
  }
}

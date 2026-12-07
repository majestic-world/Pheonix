import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { readFile } from 'node:fs/promises';
import { setTimeout as delay } from 'node:timers/promises';
import { go, waitFor } from './browser-navigation.mjs';
import { pressButton } from './window-controls.mjs';

const models = [
  {name:'iPhone 17 Pro Max', width:440, height:956, dpr:3, mobile:true, ua:/iPhone.*Mobile\/.+Safari\//, platform:'iPhone'},
  {name:'iPad Air 11″ (M2)', width:820, height:1180, dpr:2, mobile:true, ua:/iPad.*Mobile\/.+Safari\//, platform:'iPad'},
  {name:'MacBook Pro 14″ (M4)', width:1512, height:982, dpr:2, mobile:false, ua:/Macintosh.*Safari\//, platform:'MacIntel'},
];

async function until(read, predicate, message) {
  const deadline = Date.now() + 8000;
  let value;
  do { value = await read(); if (value && predicate(value)) return value; await delay(60); } while (Date.now() < deadline);
  assert.fail(`${message}: ${JSON.stringify(value)}`);
}

async function withFixture(run) {
  const page = await readFile(new URL('./fixtures/browser-device.html',import.meta.url));
  let latest;
  const requests = [];
  const servers = [];
  const handle = async (req, res) => {
    if (req.url === '/report') {
      let body = ''; for await (const chunk of req) body += chunk;
      latest = JSON.parse(body); res.writeHead(204).end();
    } else if (req.url === '/favicon.ico') {
      res.writeHead(204).end();
    } else {
      requests.push({path:req.url, ua:req.headers['user-agent']});
      res.writeHead(200, {'content-type':'text/html; charset=utf-8','cache-control':'no-store'}).end(page);
    }
  };
  const listen = async host => {
    const server = createServer(handle);
    await new Promise((ok, fail) => { server.once('error',fail); server.listen(0,host,ok); });
    servers.push(server);
    return `http://${host}:${server.address().port}`;
  };
  try {
    const base = await listen('127.0.0.1');
    await run(base, (matches, message) => until(() => latest, matches, message), requests, listen);
  } finally {
    await Promise.all(servers.map(server => new Promise(ok => { server.close(ok); server.closeAllConnections(); })));
  }
}

function deviceSelector(win) {
  let current = 'Desktop';
  return async next => {
    await pressButton(win, `Dispositivo: ${current}`);
    const item = await until(async () => (await win.find({role:'menuitem',title:next})).find(e => e.title === next), Boolean, `Opção ${next}`);
    await item.click(); current = next;
  };
}

function matchesModel(r, model, native) {
  return r.width === model.width && r.height === model.height && r.dpr === model.dpr &&
    r.screen[0] === model.width && r.screen[1] === model.height &&
    r.touch === (model.mobile ? 5 : native.touch) && model.ua.test(r.ua) && r.platform === model.platform &&
    r.portrait === (model.height > model.width) &&
    (model.mobile || r.orientation[1] === 0);
}

function matchesNewDocument(r, model, native) {
  return matchesModel(r,model,native) && r.orientation[0] === (model.mobile ? 'portrait-primary' : 'landscape-primary') &&
    r.orientation[1] === 0;
}

async function nativeArea(win) {
  const [surface] = await win.find({role:'button',title:'Área de teste'});
  assert.ok(surface, 'Native viewport must expose the fixture');
  return surface.bounds();
}

function fit(model, native, area) {
  const scale = Math.min(1,native.width/model.width,native.height/model.height);
  const width = area.width*model.width*scale/native.width, height = area.height*model.height*scale/native.height;
  return {x:area.x+(area.width-width)/2,y:area.y+(area.height-height)/2,width,height,scale};
}

async function edgeHit(win, report, live, model, geometry) {
  await waitFor(win,'Área de teste');
  let shot = await win.screenshot({silent:true});
  if (shot.covered) { await win.raise(); shot = await win.screenshot({silent:true}); }
  assert.ok(!shot.covered,'Fixture must be visible');
  const x = Math.round((geometry.x+geometry.width*.9-win.bounds.x)*shot.width/win.bounds.width);
  const y = Math.round((geometry.y+geometry.height*.9-win.bounds.y)*shot.height/win.bounds.height);
  await win.move(x,y); await win.click(x,y);
  await report(r => r.id === live.id && r.width === model.width && r.height === model.height &&
    r.hits > live.hits && Math.abs(r.hit[0]-.9)<.025 && Math.abs(r.hit[1]-.9)<.025 &&
    r.hit[2] === (model.mobile ? 'touch' : 'mouse'), `Hit testing in fitted ${model.name} viewport`);
}

export async function verifyDevices(win) {
  await withFixture(async (base, report, requests, listen) => {
    // Keep cross-site navigation without depending on which IP family resolves localhost.
    const mobileBase = await listen('127.0.0.2');
    const select = deviceSelector(win);
    await go(win,base+'/desktop'); await waitFor(win,'Área de teste');
    const native = await report(r => r.path === '/desktop' && r.width > 0, 'Viewport nativa');
    assert.match(native.ua,/Windows/); assert.equal(native.ua,requests.at(-1).ua);
    const area = await nativeArea(win);
    let doc = native.id;
    for (const model of models) {
      const before = requests.length;
      await select(model.name);
      const live = await report(r => r.id !== doc && matchesNewDocument(r,model,native),`Recarga automática: ${model.name}`);
      assert.deepEqual(requests.slice(before), [{path:live.path, ua:live.ua}]);
      await edgeHit(win,report,live,model,fit(model,native,area));
      const path = `/page-${model.width}`;
      await go(win,(model.mobile ? mobileBase : base)+path);
      const navigated = await report(r => r.id !== live.id && r.path === path && matchesNewDocument(r,model,native),
        `Emulação e orientação no novo documento: ${model.name}`);
      assert.equal(requests.find(req => req.path === path).ua,navigated.ua);
      doc = navigated.id;
    }
    const restored = r => ['width','height','dpr','touch','ua','platform'].every(k => r[k] === native[k]) &&
      r.screen.every((n,i) => n === native.screen[i]);
    await select('Desktop');
    await report(r => r.id !== doc && restored(r),'Recarga automática ao voltar ao Desktop');

    // Submit the already prepared URL immediately after selecting; do not wait for a page report first.
    const [field] = await win.find({role:'textfield',title:'Endereço do navegador'});
    await field.click(); await win.press('ctrl+a'); await win.type(mobileBase+'/race');
    const [open] = await win.find({role:'button',title:'Abrir endereço'});
    await select(models[0].name); await open.click();
    const phone = await report(r => r.path === '/race' && matchesNewDocument(r,models[0],native),'Navegação imediata com iPhone');
    assert.equal(requests.find(req => req.path === '/race').ua,phone.ua,'First HTTP request must use the selected profile');
    const [reload] = await win.find({role:'button',title:'Recarregar'});
    const beforeReload = requests.length;
    await select('Desktop'); await reload.click();
    await report(r => r.path === '/race' && r.id !== phone.id && restored(r) && r.orientation.every((n,i) => n === native.orientation[i]),
      'Recarga imediata com o desktop nativo');
    assert.equal(requests.slice(beforeReload).find(req => req.path === '/race').ua,native.ua);
  });
}

export async function verifyViewportResize(win, resize) {
  await withFixture(async (base, report) => {
    win = await resize(false);
    await go(win,base+'/small'); await waitFor(win,'Área de teste');
    const small = await report(r => r.path === '/small','Viewport restaurada');
    const smallArea = await nativeArea(win);
    win = await resize(true);
    const large = await report(r => r.id === small.id && r.width >= small.width && r.height >= small.height &&
      (r.width > small.width || r.height > small.height),'Maximizar deve aumentar o viewport CSS do Desktop');
    const largeArea = await nativeArea(win);
    const model = models[2], select = deviceSelector(win);
    const fittedSmall = fit(model,small,smallArea), fittedLarge = fit(model,large,largeArea);
    assert.notEqual(fittedLarge.scale,fittedSmall.scale,'Fixture must exercise two distinct visual scales');
    await select(model.name);
    const live = await report(r => r.id !== small.id && matchesNewDocument(r,model,small),'Viewport emulado maximizado');
    const matches = r => r.id === live.id && matchesModel(r,model,small);
    await edgeHit(win,report,live,model,fittedLarge);
    win = await resize(false);
    await edgeHit(win,report,await report(matches,'Viewport emulado restaurado'),model,fittedSmall);
    await select('Desktop');
    await report(r => r.id !== live.id && r.width === small.width && r.height === small.height,'Restaurar deve recuperar a geometria nativa');

    await go(win,base+'/second'); await report(r => r.path === '/second','Segundo documento');
    await pressButton(win,'Chat 1: Oh My Pi');
    await pressButton(win,'Navegador: Device fixture /second'); await waitFor(win,'Área de teste');
    await pressButton(win,'Abrir: Beta'); await pressButton(win,'Abrir: project'); await waitFor(win,'Área de teste');
    await pressButton(win,'Voltar'); await report(r => r.path === '/small','Voltar após restaurar projeto e aba');
    await pressButton(win,'Avançar'); await report(r => r.path === '/second','Avançar após restaurar projeto e aba');
  });
}

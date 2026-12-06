import { appendFileSync, existsSync } from 'node:fs';
import { createInterface } from 'node:readline';
import { setTimeout as delay } from 'node:timers/promises';

const send = frame => process.stdout.write(`${JSON.stringify(frame)}\n`);
const ok = (id, response) => send({type:'control_response',response:{subtype:'success',request_id:id,response}});
const requestId = 'permission-product-write';
const recovery = process.env.PHOENIX_CHAT_RECOVERY === '1';
let interrupts = 0;

async function checkpoint(name) {
  const path = `${process.env.PHOENIX_CHAT_TRACE}.${name}`;
  while (!existsSync(path)) await delay(30);
}

async function streamActivity() {
  const event = event => send({type:'stream_event', event});
  const start = (index, content_block) => event({type:'content_block_start',index,content_block});
  const delta = (index, delta) => event({type:'content_block_delta',index,delta});
  const stop = index => event({type:'content_block_stop',index});
  event({type:'message_start',message:{id:'catalog-plan'}});
  for (let i=0;i<4;i++) {
    start(i,{type:'thinking',thinking:''});
    delta(i,{type:'thinking_delta',thinking:`Etapa ${i+1}\nConferindo a seção ${i+1} do catálogo.`});
    await checkpoint(`thought-${i}`);
    stop(i);
  }
  start(4,{type:'tool_use',id:'fixture-edit',name:'Edit',input:{}});
  delta(4,{type:'input_json_delta',partial_json:'{"file_path":"product.html","old_string":"<p>Antigo</p>","new_string":"<p>Novo'});
  await checkpoint('edit-start');
  delta(4,{type:'input_json_delta',partial_json:'</p>\\n<p>Disponível</p>"}'});
  await checkpoint('edit-end');
  stop(4);
  start(5,{type:'tool_use',id:'fixture-write',name:'Write',input:{}});
  delta(5,{type:'input_json_delta',partial_json:'{"file_path":"catalog.js","content":"const catalog = ['});
  await checkpoint('write-start');
  delta(5,{type:'input_json_delta',partial_json:'\\n  \\"café\\"\\n];"}'});
  await checkpoint('write-end');
  stop(5);
  event({type:'message_stop'});
}
for await (const line of createInterface({input:process.stdin, crlfDelay:Infinity})) {
  const frame = JSON.parse(line);
  appendFileSync(process.env.PHOENIX_CHAT_TRACE, `${line}\n`);
  if (frame.type === 'control_request') {
    if (frame.request.subtype === 'initialize') {
      ok(frame.request_id, {models: recovery ? [{value:'alpha',displayName:'Alpha'},{value:'beta',displayName:'Beta'}] : [], commands:[]});
    } else if (frame.request.subtype === 'get_settings') {
      ok(frame.request_id, recovery ? {applied:{model:'alpha'}} : {settings:{}});
    } else if (recovery && frame.request.subtype === 'set_model') {
      await checkpoint('reject-model');
      send({type:'control_response',response:{subtype:'error',request_id:frame.request_id,error:'Modelo indisponível'}});
      // Wait for the picker to be open before an autonomous turn begins.
      await checkpoint('start-task');
      send({type:'stream_event',event:{type:'message_start',message:{id:'background'}}});
      await checkpoint('finish-task');
      send({type:'result',subtype:'success',result:'Tarefa concluída.',uuid:'background-done'});
      await checkpoint('ask');
      send({type:'control_request',request_id:requestId,request:{subtype:'can_use_tool',tool_name:'Write',input:{file_path:'offline-test',content:'fixture'}}});
    } else if (recovery && frame.request.subtype === 'interrupt') {
      if (++interrupts === 1) {
        send({type:'control_response',response:{subtype:'error',request_id:frame.request_id,error:'Interrupção recusada'}});
      } else {
        ok(frame.request_id,{});
        send({type:'result',subtype:'success',result:'Cancelado.',uuid:'cancelled'});
      }
    }
  } else if (frame.type === 'user') {
    if (recovery) continue; // Keep this accepted turn active until the second interrupt.
    if (process.env.PHOENIX_CHAT_LIVE_TEST) await streamActivity();
    const rows = Array.from({length:500}, (_,i) => `    <article id="product-${i}"><h2>Product ${i}</h2><p>Available in store &amp; online.</p></article>`);
    const content = ['<!doctype html>','<html lang="en"><head><title>Product catalog</title></head>', '<body><main>',...rows,'</main></body></html>'].join('\n');
    send({type:'control_request',request_id:requestId,request:{subtype:'can_use_tool',tool_name:'Write',tool_use_id:'toolu_catalog',input:{file_path:'product.html',content},permission_suggestions:[{type:'addRules',rules:[{toolName:'Write',ruleContent:'product.html'}],behavior:'allow',destination:'session'}]}});
  } else if (frame.type === 'control_response' && frame.response.request_id === requestId) {
    // Never call a tool, even if the client unexpectedly grants permission.
    if (recovery) continue;
    send({type:'result',subtype:'success',result:'Fixture finished.',is_error:false});
  }
}

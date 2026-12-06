import { appendFileSync } from 'node:fs';
import { createInterface } from 'node:readline';

const send = frame => process.stdout.write(`${JSON.stringify(frame)}\n`);
const ok = (id, response) => send({type:'control_response',response:{subtype:'success',request_id:id,response}});
const requestId = 'permission-product-write';
for await (const line of createInterface({input:process.stdin, crlfDelay:Infinity})) {
  const frame = JSON.parse(line);
  appendFileSync(process.env.PHOENIX_CHAT_TRACE, `${line}\n`);
  if (frame.type === 'control_request') {
    if (frame.request.subtype === 'initialize') ok(frame.request_id, {models:[], commands:[]});
    else if (frame.request.subtype === 'get_settings') ok(frame.request_id, {settings:{}});
  } else if (frame.type === 'user') {
    const rows = Array.from({length:500}, (_,i) => `    <article id="product-${i}"><h2>Product ${i}</h2><p>Available in store &amp; online.</p></article>`);
    const content = ['<!doctype html>','<html lang="en"><head><title>Product catalog</title></head>', '<body><main>',...rows,'</main></body></html>'].join('\n');
    send({type:'control_request',request_id:requestId,request:{subtype:'can_use_tool',tool_name:'Write',tool_use_id:'toolu_catalog',input:{file_path:'product.html',content}}});
  } else if (frame.type === 'control_response' && frame.response.request_id === requestId) {
    // Never call a tool, even if the client unexpectedly grants permission.
    send({type:'result',subtype:'success',result:'Fixture finished.',is_error:false});
  }
}

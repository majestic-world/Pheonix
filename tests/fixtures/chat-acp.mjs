// Offline wire peer for the native chat window scenario. No model, tools or network access.
import { appendFileSync, existsSync } from 'node:fs';
import { createInterface } from 'node:readline';
import { resolve } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';

const trace = (value) => appendFileSync(process.env.PHOENIX_CHAT_TRACE, JSON.stringify(value) + '\n');
const emit = (value) => process.stdout.write(JSON.stringify({ jsonrpc: '2.0', ...value }) + '\n');
const sessionId = 'smoke';
const option = (id, name, currentValue, values) => ({ id, name, type: 'select', currentValue, options: values.map(value => ({value, name:value})) });
const options = [option('model', 'Modelo local', 'Atlas Mini', ['Atlas Mini','Atlas Pro','Atlas Code']), option('thought_level', 'Nível de pensamento', 'Baixo', ['Baixo','Médio','Alto']), option('mode','Modo','Leitura',['Leitura','Plano'])];
const update = (value) => emit({method:'session/update',params:{sessionId, update:value}});
// The peer cannot advance until the native window has displayed this intermediate state.
async function displayed(stage) {
  const deadline = Date.now() + 30000;
  while (!existsSync(`${process.env.PHOENIX_CHAT_TRACE}.${stage}`)) {
    if (Date.now() >= deadline) throw Error(`Window did not acknowledge ${stage}`);
    await delay(30);
  }
}
let turn, count = 0;
for await (const line of createInterface({input:process.stdin})) {
  const frame = JSON.parse(line);
  trace(frame);
  const { method, id, params } = frame;
  const reply = result => emit({id, result});
  switch (method) {
    case 'initialize': reply({ protocolVersion:1, agentCapabilities:{promptCapabilities:{image:true}}, authMethods:[] }); break;
    case 'session/new': reply({sessionId, configOptions:options}); break;
    case 'session/set_config_option': {
      const config = options.find(o => o.id === params.configId);
      config.currentValue = params.value;
      reply({configOptions:options});
      break;
    }
    case 'session/prompt': {
      turn = id;
      if (++count === 2) {
        const kind = 'agent_thought_chunk', messageId = 'live-thought';
        const text = (text) => update({sessionUpdate:kind,messageId,content:{type:'text',text}});
        update({sessionUpdate:'tool_call',toolCallId:'previous-read',kind:'read',title:'Ler catálogo',status:'in_progress'});
        text('Conferindo o cabeçalho do catálogo');
        await displayed('first-thought');
        update({sessionUpdate:'plan',entries:[{content:'Conferir o catálogo',status:'in_progress'}]});
        update({sessionUpdate:'tool_call_update',toolCallId:'previous-read',status:'completed'});
        text(' e os preços.\n\nDepois vou comparar os itens.');
        await displayed('continued-thought');
        update({sessionUpdate:'tool_call',toolCallId:'write-prices',title:'write: prices.js',name:'write',kind:'edit',status:'pending',locations:[{path:resolve('prices.js')}],rawInput:{path:'prices.js',content:'const price = 12;\nconst total = price * 2;\nexport { total };'}});
        await displayed('write-preview');
        update({sessionUpdate:'tool_call_update',toolCallId:'write-prices',status:'completed'});
        await displayed('settled-preview');
        const path = resolve('catalog.js');
        update({sessionUpdate:'tool_call',toolCallId:'edit-catalog',title:'edit',name:'edit',kind:'edit',status:'pending',rawInput:{input:'*** Begin Patch\n[catalog.js#AB12]\nPUT 2.=2:\n+const next = 2;\n*** End Patch'}});
        await displayed('edit-input');
        const oldText='// Catalog\nconst prior = 1;\n// End', newText='// Catalog\nconst next = 2;\n// End';
        const summary={type:'text',text:'[catalog.js#1234]\n1:// Catalog\n2:const next = 2;\n3:// End'};
        update({sessionUpdate:'tool_call_update',toolCallId:'edit-catalog',status:'completed',locations:[{path}],content:[{type:'diff',path,oldText,newText},{type:'content',content:summary}],rawOutput:{content:[summary],details:{path,op:'update',diff:' 1|// Catalog\n-2|const prior = 1;\n+2|const next = 2;\n 3|// End',oldText,newText,firstChangedLine:2}}});
        await displayed('edit-result');
        break;
      }
      if (count > 2) break;
      const thought = 'Conferir a entrada, ler o arquivo de exemplo e verificar a ordem dos eventos. ';
      for(let i=0;i<1000;i++) update({sessionUpdate:'agent_thought_chunk',content:{type:'text',text:i===999?'\n**Conferindo o arquivo do projeto**':thought[i%thought.length]}});
      update({sessionUpdate:'tool_call', toolCallId:'check', title:'read: sample.txt', kind:'read', status:'in_progress',rawInput:{path:'sample.txt'}});
      await displayed('tool');
      update({sessionUpdate:'tool_call_update', toolCallId:'check', status:'completed',content:[{type:'content',content:{type:'text',text:'Resultado do exemplo.'}}]});
      const answer = 'O **chat nativo** organiza as mensagens e mantém as atividades disponíveis para inspeção.\n\n'
        + 'O seletor ao lado de enviar controla o `modelo` e o nível de raciocínio. Para ver exatamente o que foi executado, expanda a ferramenta acima.';
      update({sessionUpdate:'agent_message_chunk',content:{type:'text',text:'A leitura começou. '}});
      await displayed('partial');
      update({sessionUpdate:'agent_message_chunk',content:{type:'text',text:answer}});
      update({sessionUpdate:'usage_update',used:19173,size:500000,cost:{amount:0.038675999999999995,currency:'USD'}});
      emit({method:'session/request_permission',id:'approval',params:{sessionId,toolCall:{toolCallId:'next',title:'Pedido de teste'},options:[{optionId:'deny',name:'Recusar teste',kind:'reject_once'},{optionId:'allow',name:'Permitir teste',kind:'allow_once'}]}});
      break;
    }
    case 'session/cancel': emit({id:turn,result:{stopReason:'cancelled'}}); break;
    default:
      if (id === 'approval' && frame.result) emit({id:turn,result:{stopReason:'end_turn'}});
      else if (method && id !== undefined) emit({id,error:{code:-32601,message:`Unknown method: ${method}`}});
  }
}

// Offline wire peer for the native chat window scenario. No model, tools or network access.
import { once } from 'node:events';
import { appendFileSync, existsSync } from 'node:fs';
import { createInterface } from 'node:readline';
import { resolve } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';

const trace = (value) => appendFileSync(process.env.PHOENIX_CHAT_TRACE, JSON.stringify(value) + '\n');
const emit = (value) => process.stdout.write(JSON.stringify({ jsonrpc: '2.0', ...value }) + '\n');
const sessionId = 'smoke';
const option = (id, name, currentValue, values) => ({ id, name, type: 'select', currentValue, options: values.map(value => ({value, name:value})) });
const model = {
  id:'model', name:'Modelo local', type:'select', currentValue:'venice/deepseek-v3',
  options:[
    {value:'venice/deepseek-v3', name:'DeepSeek', description:'venice/deepseek-v3'},
    {value:'openrouter/deepseek/deepseek-v3', name:'DeepSeek', description:'openrouter/deepseek/deepseek-v3'},
    {value:'atlas', name:'Atlas'},
  ],
};
const options = [model, option('thought_level', 'Nível de pensamento', 'Baixo', ['Auto','Baixo','Médio','Alto']), option('mode','Modo','Leitura',['Leitura','Plano'])];
const speed = {id:'fastMode', name:'Fast mode', type:'boolean', currentValue:false};
const configSnapshot = () => model.currentValue.startsWith('openrouter/') ? [...options,speed] : options;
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
let rejectedImages = false;
async function streamUntilCancelled(id) {
  trace({fixture:'streaming'});
  while (turn === id) {
    for (let i = 0; i < 128; i++) {
      const ok = update({sessionUpdate:'agent_thought_chunk',messageId:'burst',content:{type:'text',text:'processando '}});
      if (!ok) { await once(process.stdout,'drain'); break; }
    }
    // Give stdin a chance to dispatch cancel, independently of stdout backpressure.
    await delay(3);
  }
}
for await (const line of createInterface({input:process.stdin})) {
  const frame = JSON.parse(line);
  trace(frame);
  const { method, id, params } = frame;
  const reply = result => emit({id, result});
  switch (method) {
    case 'initialize': reply({ protocolVersion:1, agentCapabilities:{loadSession:true,promptCapabilities:{image:true}}, authMethods:[] }); break;
    case 'session/load':
      if (params.sessionId !== sessionId) throw Error('Unknown ACP session');
      reply({configOptions:configSnapshot()});
      break;
    case 'session/new':
      reply({sessionId, configOptions:configSnapshot()});
      update({sessionUpdate:'available_commands_update', availableCommands:[
        {name:'skill:revisar',description:'Revisar alterações do projeto'},
        {name:'skill:thermo-nuclear-code-quality-review',description:'Run an extremely strict maintainability review for abstraction quality, giant modules, deeply nested control flow and duplicated code across the entire project before reporting findings.'},
      ]});
      break;
    case 'session/set_config_option': {
      const config = configSnapshot().find(o => o.id === params.configId);
      if (!config || (config === speed && typeof params.value !== 'boolean')) {
        emit({id,error:{code:-32602,message:'Unsupported option or value'}});
        break;
      }
      if (config === model && params.value === 'atlas' && existsSync(`${process.env.PHOENIX_CHAT_TRACE}.hold-model`)) {
        await displayed('reject-model');
        reply({configOptions:configSnapshot()}); // An RPC success, but the requested model was not applied.
        break;
      }
      config.currentValue = params.value;
      reply({configOptions:configSnapshot()});
      break;
    }
    case 'session/prompt': {
      turn = id;
      if (params.prompt.some(part => part.type === 'image')) {
        if (params.prompt.some(part => part.type === 'text') && !rejectedImages) {
          rejectedImages = true;
          update({sessionUpdate:'usage_update',used:30000,size:500000});
          await displayed('reject-image');
          emit({id,error:{code:-32602,message:'A imagem foi recusada antes da geração.'}});
          turn = undefined;
        } else if (rejectedImages && params.prompt.every(part => part.type === 'image')) {
          process.exit(0); // EOF before the image-only turn starts.
        } else {
          update({sessionUpdate:'agent_message_chunk',messageId:`image-${id}`,content:{type:'text',text:'Imagem recebida.'}});
        }
        break;
      }
      if (params.prompt.some(part => part.text === 'Acompanhar revisão local')) {
        const plan = statuses => update({sessionUpdate:'plan',entries:['Ler fontes','Revisar parser','Validar'].map((content,i)=>({content,status:statuses[i]}))});
        const worker = {index:0,id:'Audit',agent:'task',task:'Inspecionar parser'};
        plan(['completed','in_progress','pending']);
        update({sessionUpdate:'tool_call',toolCallId:'inspect',name:'task',title:'task',kind:'other',status:'pending',rawInput:{agent:'task',name:worker.id,task:worker.task}});
        update({sessionUpdate:'tool_call_update',toolCallId:'inspect',status:'in_progress',rawOutput:{details:{results:[],progress:[{...worker,status:'running'}]}}});
        await displayed('worker-visible');
        plan(['completed','completed','completed']);
        update({sessionUpdate:'tool_call_update',toolCallId:'inspect',status:'completed',rawOutput:{details:{results:[{...worker,exitCode:0,aborted:false,output:'Verificado'}]}}});
        await displayed('worker-finished');
        update({sessionUpdate:'plan',entries:[]});
        reply({stopReason:'end_turn'});
        break;
      }
      if (process.env.PHOENIX_CHAT_BURST === '1') { void streamUntilCancelled(id); break; }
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
      update({sessionUpdate:'usage_update',used:175000,size:500000});
      for (const [messageId,text] of [['idle-1','.'],['idle-2',' … '],['idle-3','...']]) {
        update({sessionUpdate:'agent_message_chunk',messageId,content:{type:'text',text}});
      }
      const thought = 'Conferir a entrada, ler o arquivo de exemplo e verificar a ordem dos eventos. ';
      for(let i=0;i<1000;i++) update({sessionUpdate:'agent_thought_chunk',content:{type:'text',text:i===999?'\n**Conferindo o arquivo do projeto**':thought[i%thought.length]}});
      update({sessionUpdate:'tool_call', toolCallId:'check', title:'read: sample.txt', kind:'read', status:'in_progress',rawInput:{path:'sample.txt'}});
      await displayed('tool');
      update({sessionUpdate:'tool_call_update', toolCallId:'check', status:'completed',content:[{type:'content',content:{type:'text',text:'Resultado do exemplo.'}}]});
      update({sessionUpdate:'agent_message_chunk',messageId:'commentary',content:{type:'text',text:'A leitura começou.'}});
      await displayed('partial');
      update({sessionUpdate:'plan',entries:[{content:'Conferir o exemplo',status:'completed'}]});
      emit({method:'session/request_permission',id:'approval',params:{sessionId,toolCall:{toolCallId:'next',title:`Ler ${'W'.repeat(52)} DESTINO.json`},options:[{optionId:'deny',name:'Recusar teste',kind:'reject_once'},{optionId:'allow',name:'Permitir teste',kind:'allow_once'}]}});
      break;
    }
    case 'session/cancel': emit({id:turn,result:{stopReason:'cancelled'}}); turn = undefined; break;
    default:
      if (id === 'approval' && frame.result) {
        for (const text of process.env.PHOENIX_CHAT_ANSWER.split(/(?=\n\n)/)) {
          update({sessionUpdate:'agent_message_chunk',messageId:'answer',content:{type:'text',text}});
        }
        update({sessionUpdate:'usage_update',used:19173,size:500000,cost:{amount:0.038675999999999995,currency:'USD'}});
        emit({id:turn,result:{stopReason:'end_turn'}});
      } else if (method && id !== undefined) emit({id,error:{code:-32601,message:`Unknown method: ${method}`}});
  }
}

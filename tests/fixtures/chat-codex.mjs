// Offline app-server: the window controls when each turn is refused or accepted.
import { appendFileSync, existsSync } from 'node:fs';
import { createInterface } from 'node:readline';
import { setTimeout as delay } from 'node:timers/promises';

const trace = process.env.PHOENIX_CHAT_TRACE;
const emit = value => process.stdout.write(`${JSON.stringify(value)}\n`);
async function checkpoint(stage) {
  const deadline = Date.now() + 30000;
  while (!existsSync(`${trace}.${stage}`)) {
    if (Date.now() >= deadline) throw Error(`Missing window checkpoint: ${stage}`);
    await delay(30);
  }
}
let starts = 0;
wire: for await (const line of createInterface({input:process.stdin})) {
  const frame = JSON.parse(line);
  appendFileSync(trace, `${line}\n`);
  const reply = result => emit({id:frame.id,result});
  switch (frame.method) {
    case 'initialize': reply({}); break;
    case 'initialized': break;
    case 'thread/start': reply({thread:{id:'fixture'},model:'vision'}); break;
    case 'model/list': reply({data:[{model:'vision',displayName:'Visão local',inputModalities:['image','text']}]}); break;
    case 'skills/list':
      reply({data:[{cwd:frame.params.cwds[0], skills:['check','page'].map(name => ({name,path:`local/${name}/SKILL.md`,enabled:true}))}]});
      break;
    case 'collaborationMode/list': reply({data:[]}); break;
    case 'turn/start':
      if (++starts === 1) {
        await checkpoint('reject-turn');
        emit({id:frame.id,error:{code:-32602,message:'Anexo temporariamente indisponível'}});
        break;
      }
      await checkpoint('accept-turn');
      reply({turn:{id:'accepted'}});
      emit({method:'turn/started',params:{threadId:'fixture',turn:{id:'accepted',status:'inProgress'}}});
      emit({method:'item/completed',params:{threadId:'fixture',turnId:'accepted',item:{type:'agentMessage',id:'answer',phase:'final_answer',text:'Recebido.'}}});
      emit({method:'turn/completed',params:{threadId:'fixture',turn:{id:'accepted',status:'completed'}}});
      break wire;
    default: if (frame.id !== undefined) emit({id:frame.id,error:{code:-32601,message:'Unsupported method'}});
  }
}
process.stdin.destroy();

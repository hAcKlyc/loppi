import assert from 'node:assert/strict'
import { Context, Service } from '@deepseek-ai/cordis'
import AgentLoop from '@deepseek-ai/dsh-agent-loop'
import Agents from '@deepseek-ai/dsh-agent'
import Sessions from '@deepseek-ai/dsh-session-store'
import { ArraySessionData, SessionDataService } from '@deepseek-ai/dsh-session-data'
import Projections from '@deepseek-ai/dsh-session-projection'
import SystemPrompt from '@deepseek-ai/dsh-system-prompt'
import Tools, { defineTool } from '@deepseek-ai/dsh-tools'
import { NativeToolRegistry } from '@deepseek-ai/dsh-tools/pipeline'
import { createUserMessage } from '@deepseek-ai/dsh-llm'

// Synthetic data only. No provider, filesystem backend or additional plugins.
const current = {event:'demo-2',term:'洛皮'}
const correction = {event:'demo-1',source:'user_edit',from:'洛皮',to:'Loppi'}
const executed = [], candidates = [], ends = [], results = [], steps = []
let requests = 0
class Memory extends SessionDataService {
  async createData(header) {
    return new ArraySessionData({header, inheritedEventCount:0,events:[]},this)
  }
  async open() {throw Error('no persistence')}
}
class Offline extends Service {
  constructor(ctx){super(ctx,'llm')}
  async prepareCall(config) {return {config,adapterDefaults:{},stream}}
}
async function* stream(req) {
  const step = ++requests
  assert.ok(step <= 2, 'unexpected third model request')
  const last = req.messages.at(-1)
  assert.equal(last.role,step===1?'user':'tool')
  if(step===2){
    assert.equal(last.toolCallId,'call-1')
    assert.equal(last.isError,false)
  }
  const data = JSON.parse(last.content[0].text)
  assert.deepEqual(data,step===1 ? current : correction)
  const name = step===1 ? 'lookup' : 'propose'
  assert.ok(req.tools.some(tool=>tool.name===name))
  const args = step===1 ? {term:data.term} : {from:data.from,to:data.to,evidence:data.event}
  const id = 'call-'+step, raw = JSON.stringify(args)
  yield {type:'block-start',index:0,blockType:'tool-call'}
  yield {type:'tool-call-delta',index:0,id,name,argumentsDelta:raw}
  yield {type:'block-end',index:0,block:{type:'tool-call',id,name,arguments:raw}}
  yield {type:'finish',reason:{kind:'tool-calls'}}
}
const ctx = new Context()
try {
  for(const plugin of [Memory,Projections,Sessions,Agents,SystemPrompt,Tools,Offline,AgentLoop]) await ctx.plugin(plugin)
  ctx.tools.setRoot(new NativeToolRegistry())
  for(const [name,keys] of [['lookup',['term']],['propose',['from','to','evidence']]]) {
    ctx.tools.register(defineTool({
      name,description:name,
      parameters:Object.fromEntries(keys.map(k=>[k,{type:'string',required:true}])),
      output:{schema:{type:'string'},render:(_,text)=>[{type:'text',text}]},
      async execute(args,exec) {
        executed.push(name)
        if (name==='lookup') {
          assert.equal(args.term,correction.from)
          assert.notEqual(current.event,correction.event)
          return JSON.stringify(correction)
        }
        assert.deepEqual({...args},{from:'洛皮',to:'Loppi',evidence:'demo-1'})
        candidates.push({...args,status:'pending'})
        exec.concludeTurn()
        return JSON.stringify({status:'pending'})
      }
    }))
  }
  ctx.on('session/event',(_,event)=>{
    if(event.type==='turn/end') ends.push(event.data.reason)
    if(event.type==='step/end') steps.push(event.data.step)
    if(event.type==='tool/result') results.push(event.data.message)
  })
  const handle = await ctx.agents.create({agentOptions:{provider:'offline',model:'synthetic'}})
  try {
    handle.agent.followup(createUserMessage({source:{kind:"user"},content:[{type:'text',text:JSON.stringify(current)}]}))
    await new Promise(resolve=>setImmediate(resolve))
    while(handle.agent.status!=='idle')await new Promise(resolve=>setImmediate(resolve))
    assert.deepEqual(ends,[{kind:'completed'}])
    assert.equal(steps.length,2)
    assert.deepEqual(results.map(m=>[m.toolCallId,m.isError]),[['call-1',false],['call-2',false]])
    assert.equal(requests,2)
    assert.deepEqual(executed,['lookup','propose'])
    assert.deepEqual(candidates,[{from:'洛皮',to:'Loppi',evidence:'demo-1',status:'pending'}])
    console.log(JSON.stringify({turns:ends.length,steps:steps.length,mockModelCalls:requests,tools:executed,candidates,ended:ends[0].kind}))
  } finally {await handle.dispose()}
} finally {await ctx.fiber.dispose()}

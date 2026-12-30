// Real settings and receipt observer, isolated DOM and synthetic IPC only.
import assert from 'node:assert/strict';
import { registerHooks, createRequire } from 'node:module';
import { readFileSync, existsSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
process.env.TZ = 'America/New_York';
import ts from 'typescript';

const requireTest = createRequire(import.meta.url);
const { JSDOM } = requireTest('jsdom');
const dom = new JSDOM('<div id="root"></div>', { url: 'http://localhost/', pretendToBeVisual: true });
for (const name of ['window', 'document', 'HTMLElement', 'HTMLButtonElement','HTMLDialogElement','HTMLInputElement','HTMLSelectElement', 'HTMLTextAreaElement', 'Event', 'MouseEvent', 'KeyboardEvent', 'MutationObserver']) globalThis[name] = dom.window[name];
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
globalThis.ResizeObserver = class { observe() {} disconnect() {} };
window.isTauri = true;
globalThis.isTauri = true;
globalThis.requestAnimationFrame = dom.window.requestAnimationFrame.bind(dom.window);
globalThis.cancelAnimationFrame = dom.window.cancelAnimationFrame.bind(dom.window);
const NativeDate = Date;
const fixedNow = new NativeDate(2026, 11, 27, 11).getTime();
let currentNow = fixedNow;
globalThis.Date = window.Date = class extends NativeDate {
  constructor(...args) { super(...(args.length ? args : [currentNow])); }
  static now() { return currentNow; }
};
registerHooks({
  resolve(specifier, context, next) {
    if (specifier.startsWith('.') && context.parentURL?.includes('/src/')) {
      for (const suffix of ['.ts', '.tsx']) {
        const url = new URL(specifier + suffix, context.parentURL);
        if (existsSync(url)) return next(url.href, context);
      }
    }
    return next(specifier, context);
  },
  load(url, context, next) {
    if (url.endsWith('/Rabbit.tsx')) return { format: 'module', source: 'export function Rabbit(){return null}', shortCircuit: true };
    if (/\.(css|png|svg)$/.test(url)) return { format: 'module', source: 'export default "fixture-asset"', shortCircuit: true };
    if (/\.tsx?$/.test(url)) return { format: 'module', shortCircuit: true, source: ts.transpileModule(readFileSync(fileURLToPath(url), 'utf8'), { compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext, jsx: ts.JsxEmit.ReactJSX } }).outputText };
    return next(url, context);
  },
});
HTMLDialogElement.prototype.showModal=function(){this.open=true;};
HTMLDialogElement.prototype.close=function(){this.open=false;};
const { default:React,act }=await import('react');
const { createRoot }=await import('react-dom/client');
const {mockIPC,clearMocks}=await import('@tauri-apps/api/mocks');
const { DataDialog }=await import('../src/DataDialog.tsx');
const { SettingsView }=await import('../src/WorkspaceViews.tsx');
const {useCleanupReceipts}=await import('../src/useCleanupReceipts.tsx');
const {readRange,invalid,dateInput,rangeText,mainEffect}=await import('../src/cleanup-review.ts');
const {putDraft,getDrafts,draftHidden}=await import('../src/detail-drafts.ts');
const h=React.createElement;
const at=(day,h=0,m=0,s=0,ms=0)=>new Date(2026,11,day,h,m,s,ms).getTime();
const date=new Date(at(25));
const item={title:'产品周会',id:'fixture',started_ms:at(25,16,30,5,89),ended_ms:at(25,17,30,23,876),sources:'microphone'};
const range=(scope,day,from,to)=>readRange(scope,day,{},from,to,'microphone',currentNow);
for(const [month,day,hours] of [[2,8,23],[10,1,25]]){
 const r=range('day',new Date(2026,month,day));
 assert.equal(r.to_ms-r.from_ms,hours*3600_000);
}
assert.equal(range('day',new Date(currentNow)).to_ms,currentNow);
assert.equal(range('all',date).sources,'both');
assert(invalid(range('custom',date,'2026-03-08T02:15','2026-03-08T04:15'),currentNow));
assert(invalid(range('custom',date,dateInput(at(25)),dateInput(at(25))),currentNow));
assert.equal(range('custom',date,dateInput(at(25,23,59,59,999)),dateInput(at(26))).from_ms,at(26)-1);
const foldStart=Date.parse('2026-11-01T01:15:00.112-05:00'),foldEnd=Date.parse('2026-11-01T01:25:00.112-05:00');
for(const entry of [{item:{started_ms:foldStart,ended_ms:foldEnd}},{retry:{from_ms:foldStart,to_ms:foldEnd}}]){
 const selected=readRange('custom',date,entry,dateInput(foldStart),dateInput(foldEnd),'system',currentNow);
 assert.equal(selected.from_ms,foldStart);assert.equal(selected.to_ms,foldEnd);
 assert.match(rangeText(selected,'custom'),/01:15:00.112 UTC-05:00/);
 const edited=readRange('custom',date,entry,foldStart,'2026-11-01T02:00:00','microphone',currentNow);
 assert.equal(edited.from_ms,foldStart);
 assert.match(rangeText({...selected,from_ms:foldStart-3600000},'custom'),/UTC-04:00.*UTC-05:00/);
}
const messages=[],previews=[],submissions=[],polls=[];
const notice=text=>messages.push(text);
let scenario='ok',hold,changed=false,release,refreshes=0,token=0,terminal=false;
function project(r){
 const all=r.mode==='all_data';
 const impact={created_ms:currentNow,has_content:scenario!=='empty',coarse_jobs:0,cloud_jobs:0,corrections:0,speaker_bindings:0,people:[],notes:all?1:0,events:[],runs:[],boundaries:[]};
 if(all){
   impact.people.push({id:'p',name:'小张',removed:true,outside_bindings:2,outside_history:0});
   impact.events.push({id:'fixture',title:item.title,summary_invalidated:true,adjacent:false,removed:false,labels:[{id:'x',name:changed?'新标签':'旧标签'},{id:'y',name:'会议'}]});
   impact.runs.push({id:'r',event_id:'fixture',title:item.title,name:changed?'周会简报':'会议纪要',completed:true,started_ms:item.started_ms,ended_ms:item.ended_ms});
 }
 return {type:'cleanup_preview',preview:{...r,token:'fixture-'+(++token),audio_blocks:scenario==='empty'?0:1,audio_bytes:0,coarse_segments:0,precise_segments:0,voice_samples:0,asr_tasks_awaiting_upload:0,voice_extractions_awaiting_audio:0,moment_count:all?2:0,screenshot_count:all?1:0,impact:scenario==='partial'?undefined:impact}};
}
mockIPC(async(command,args)=>{
 if(command==='entry_snapshot')return{mode:'top'};
 if(command==='cleanup_request'){
   submissions.push(args);
   if(scenario==='cancel')throw Error('cleanup_cancelled: test');
   if(scenario==='replace'&&!changed){changed=true;return {type:'cleanup_result',accepted:false,result:{type:'error',code:'cleanup_invalid',message:'cleanup preview changed: labels,workflows'}};}
   if(scenario==='unknown')throw Error('cleanup_ack_unknown: lost');
   if(scenario==='delay')await new Promise(resolve=>{release=resolve;});
   return {type:'accepted',object_id:args.request.preview_token};
 }
 if(command!=='core_request')return;
 const r=args.request;
 if(r.type==='preview_cleanup'){
   previews.push(r);
   if(scenario==='hold')return new Promise((resolve,reject)=>{hold={resolve:()=>resolve(project(r)),reject:()=>reject(Error('late failure'))};});
   return project(r);
 }
 if(r.type==='cleanup_result'){
   polls.push(r.preview_token);
   if(scenario==='missing')return {type:'error',code:'cleanup_not_found',message:'missing'};
   if(scenario==='failure')return {type:'cleanup_result',accepted:true,result:{type:'error',code:'cleanup_failed',message:'原声不可用'}};
   const ready=scenario!=='unknown'||terminal;
   return {type:'cleanup_result',accepted:ready,result:ready?{type:'cleanup_complete',physical_deletions_pending:scenario==='delay'?1:0}:null};
 }
 throw Error('unexpected '+r.type);
},{shouldMockEvents:true});
const root=createRoot(document.getElementById('root'));
const settle=async(fn=()=>{},delay=5)=>act(async()=>{await fn();await new Promise(r=>setTimeout(r,delay));});
const q=s=>document.querySelector(s);
const dialog=()=>q('dialog[open]');
const button=(text,parent=dialog()??document)=>[...parent.querySelectorAll('button')].find(b=>b.textContent.trim()===text);
const click=async target=>{const el=typeof target==='string'?button(target):target;assert(el&&!el.disabled,'missing or disabled '+target);await settle(()=>el.click());};
const field=key=>q('[data-control="'+key+'"]');
const change=async(key,value)=>settle(()=>{
 const el=field(key);
 Object.getOwnPropertyDescriptor(Object.getPrototypeOf(el),'value').set.call(el,value);
 el.dispatchEvent(new Event('input',{bubbles:true}));
 el.dispatchEvent(new Event('change',{bubbles:true}));
});
const esc=async()=>settle(()=>dialog().dispatchEvent(new KeyboardEvent('keydown',{key:'Escape',bubbles:true,cancelable:true})));
const assertDefault=()=>{assert.equal(field('scope').value,'day');assert.equal(field('sources').value,'both');assert.match(dialog().textContent,/2026\/12\/25 00:00 至 2026\/12\/26 00:00/);};
function Fixture({selection}){
 const [entry,setEntry]=React.useState(selection);
 const {watchCleanup,notices}=useCleanupReceipts(date,notice,()=>{refreshes++;});
 return h('div',null,h(SettingsView,{date,state:null,privacy:null,models:null,loginStatus:null,queues:[],onCleanupWatch:watchCleanup,onMessage:notice,onContext:async()=>{},onStatus:async()=>{},onMutate:async()=>true}),entry&&h(DataDialog,{entry,date,onClose:()=>setEntry(null),onCleanupWatch:watchCleanup,onMessage:notice}),notices);
}
let generation=0;
const enter=kind=>settle(()=>root.render(h(Fixture,{key:++generation,selection:kind?{kind,item}:null})));
try{
 await enter(null);
 for(const close of [esc,()=>click(q('dialog [aria-label="关闭弹窗"]')),()=>click('取消')]){
   await click('导出');await change('scope','all');await close();
   await click('清理');assertDefault();assert(field('raw_audio').checked);
   await change('scope','all');await click(field('all_data'));assert(button('查看全部历史的影响'));await close();
   await click('导出');assertDefault();await close();
 }
 assert.equal(submissions.length,0);
 await enter('export');await esc();await click('清理');assertDefault();await esc();
 await enter('cleanup');await click('查看影响');
 assert.equal(previews.at(-1).from_ms,item.started_ms);assert.equal(previews.at(-1).to_ms,item.ended_ms);assert.equal(previews.at(-1).sources,item.sources);
 assert(dialog().textContent.includes('16:30:05.089'));assert(dialog().textContent.includes('17:30:23.876'));
 await esc();
 for(const result of ['resolve','reject']){
   scenario='hold';await click('清理');await click('查看影响');await esc();await click('清理');await settle(()=>hold[result]());
   assertDefault();assert(!q('.data-loss'));assert(!q('.data-error'));await esc();
 }
 scenario='ok';await click('清理');await change('scope','custom');
 await change('to',dateInput(at(28)));assert(dialog().textContent.includes('结束时间不能晚于现在'));assert(button('查看影响').disabled);
 await click('改到现在');assert(!button('查看影响').disabled);
 await change('sources','microphone');await click('查看影响');
 assert.equal(document.activeElement,button('返回修改'));await click('返回修改');await settle(undefined,30);
 assert.equal(document.activeElement,field('sources'));assert.equal(field('sources').value,'microphone');
 await change('scope','all');await click('查看全部历史的影响');
 assert.equal(previews.at(-1).sources,'both');assert.equal(previews.at(-1).to_ms,currentNow);
 const shown=q('.data-scope').textContent;
 currentNow+=300000;await settle();assert.equal(q('.data-scope').textContent,shown);
 currentNow+=3600001;await click('清除所选原声');assert.equal(submissions.length,0);
 await click('重新查看影响');assert.equal(previews.at(-1).to_ms,fixedNow);await esc();
 for(const name of ['empty','partial']){
   scenario=name;await click('清理');await click('查看影响');assert(!button('清除所选原声'));
   assert(dialog().textContent.includes(name==='empty'?'没有可清理':'重新查看影响'));await esc();
 }
 // A note-only selection must give a specific loss in the AppKit sheet.
 // Its generic permanence warning is already supplied by the native host.
 const notesOnly={mode:'all_data',audio_blocks:0,screenshot_count:0,moment_count:2,
   impact:{has_content:true,notes:2,events:[],runs:[],people:[],boundaries:[]}};
 assert.equal(mainEffect(notesOnly,''),'会按时间移除 2 条笔记，不分声源');
 Object.assign(notesOnly,{moment_count:0,coarse_segments:3});
 notesOnly.impact.notes=0;
 assert.equal(mainEffect(notesOnly,''),'');
 assert.match(mainEffect(notesOnly),/无法恢复/);
 const draft={key:'n',item,at:at(25,16,35),value:'synthetic-only'};
 putDraft(draft);
 scenario='cancel';await enter('cleanup');await click(field('all_data'));await click('查看影响');
 assert(dialog().textContent.includes('1 张截图、1 条笔记'));assert(dialog().textContent.includes('1 份未保存草稿'));
 await click('继续确认清除全部数据');assert(!draftHidden(draft));assert.equal(polls.length,0);
 assert(dialog().textContent.includes('移除人物「小张」'));assert(submissions.at(-1).summary.includes('撤销选区外 2 个自动绑定'));
 assert(submissions.at(-1).summary.includes('会议纪要'));assert(submissions.at(-1).summary.includes('16:30:05.089'));
 scenario='replace';await click('继续确认清除全部数据');assert(!button('继续确认清除全部数据'));
 assert(dialog().textContent.includes('事件标签'));await click('重新查看影响');assert(dialog().textContent.includes('新标签'));assert.equal(submissions.length,2);
 scenario='unknown';await click('继续确认清除全部数据');assert(!dialog());assert(draftHidden(draft));assert(document.body.textContent.includes('正在核对清理结果'));
 assert(!messages.includes('已受理，将在后台清理'));assert(!window.localStorage.getItem('loppi.pendingCleanupNotifications').includes('microphone'));
 terminal=true;await settle(undefined,1120);assert.equal(getDrafts().length,0);assert.equal(messages.at(-1),'清理完成');assert.equal(refreshes,1);assert.equal(submissions.length,3);assert.equal(new Set(polls).size,1);
 scenario='delay';await click('清理');await click('查看影响');const submit=button('清除所选原声');
 await settle(()=>{submit.click();submit.click();});assert.equal(submissions.length,4);assert(submit.disabled);
 await settle(()=>release());assert.equal(messages.at(-1),'记录已清理，正在回收空间');
 item.started_ms=foldStart;item.ended_ms=foldEnd;
 scenario='failure';await enter('cleanup');await change('scope','custom');await change('sources','system');await click('查看影响');
 assert.equal(previews.at(-1).from_ms,foldStart);assert.equal(previews.at(-1).to_ms,foldEnd);
 assert(dialog().textContent.includes('UTC-05:00'));await click('清除所选原声');
 assert(document.body.textContent.includes('清理未完成'));await click('重新查看影响');
 assert.equal(field('scope').value,'custom');assert.equal(field('sources').value,'system');assert.equal(field('from').value,dateInput(item.started_ms));
 await click('查看影响');assert.equal(previews.at(-1).from_ms,foldStart);assert.equal(previews.at(-1).to_ms,foldEnd);await esc();
 scenario='missing';await click('清理');await click('查看影响');await click('清除所选原声');
 assert(document.body.textContent.includes('未能确认清理结果'));assert.equal(submissions.length,6);
 console.log('PASS: scoped data dialogs, frozen dates/DST, stale results, drafts, native cancellation, submission receipts');
}finally{await settle(()=>root.unmount());clearMocks();dom.window.close();}

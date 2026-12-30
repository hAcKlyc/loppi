// Real App and Tauri event bridge: overlapping refreshes and invalidation.
import assert from 'node:assert/strict';
import { registerHooks, createRequire } from 'node:module';
import { readFileSync, existsSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import ts from 'typescript';
const requireTest = createRequire(import.meta.url);
const { JSDOM } = requireTest('jsdom');
const dom = new JSDOM('<div id="root"></div>', { url:'http://localhost/', pretendToBeVisual:true });
for (const name of ['window','document','Node','HTMLButtonElement','HTMLInputElement','HTMLSelectElement','HTMLDialogElement','HTMLElement','HTMLTextAreaElement','Event','MouseEvent','KeyboardEvent','MutationObserver']) globalThis[name]=dom.window[name];
window.HTMLDialogElement.prototype.showModal=function(){this.open=true;};
window.HTMLDialogElement.prototype.close=function(){this.open=false;};
globalThis.IS_REACT_ACT_ENVIRONMENT=true;
globalThis.ResizeObserver=class {observe(){} disconnect(){}};
window.isTauri=true; globalThis.isTauri=true;
globalThis.requestAnimationFrame=dom.window.requestAnimationFrame.bind(dom.window);
globalThis.cancelAnimationFrame=dom.window.cancelAnimationFrame.bind(dom.window);
registerHooks({
 resolve(specifier,context,next) {
  if(specifier.startsWith('.') && context.parentURL?.includes('/src/')) {
   for(const suffix of ['.ts','.tsx']) {
    const url=new URL(specifier+suffix,context.parentURL);
    if(existsSync(url)) return next(url.href,context);
   }
  }
  return next(specifier,context);
 },
 load(url,context,next) {
  if(url.endsWith('/Rabbit.tsx'))return {format:'module',source:'export function Rabbit(){return null}',shortCircuit:true};
  if(/\.(css|png|svg)$/.test(url)) return {format:'module',source:'export default "fixture-asset"',shortCircuit:true};
  if(/\.tsx?$/.test(url)) return {format:'module',shortCircuit:true,source:ts.transpileModule(readFileSync(fileURLToPath(url),'utf8'),{compilerOptions:{target:ts.ScriptTarget.ES2022,module:ts.ModuleKind.ESNext,jsx:ts.JsxEmit.ReactJSX}}).outputText};
  return next(url,context);
 }
});
const {default:React,act}=await import('react');
const {createRoot}=await import('react-dom/client');
const {mockIPC,clearMocks}=await import('@tauri-apps/api/mocks');
const {emit}=await import('@tauri-apps/api/event');
const {default:App}=await import('../src/App.tsx');
const {dayBounds}=await import('../src/api.ts');
const today=dayBounds(new Date())[0];
const state={revision:1,enabled_intent:true,paused_intent:true,storage_paused:false,microphone_enabled:true,system_enabled:true,capture_state:'paused',microphone_phase:'idle',system_phase:'idle',microphone_recording:false,system_recording:false};
const pending=[]; const requests=[];
let active=0,maxActive=0;
mockIPC((command,args)=>{
 if(command==='onboarding_status')return {completed:true};
 if(command==='entry_snapshot')return {sequence:1,state,error:null,mode:'top',appearance:'sleeping',control:'resume',detail:null,notice:null};
 if(command==='privacy_status')return {microphone:1,screen_and_system_audio:1,tap_required:false,tap_ready:true};
 if(command==='login_item_status')return 1;
 if(command!=='core_request')return null;
 const r=args.request;
 if(r.type==='timeline') {
  requests.push(r); active++; maxActive=Math.max(maxActive,active);
  return new Promise(resolve=>pending.push(title=>{active--;resolve({type:'timeline',gaps:[],items:[{id:'fixture',manual_range_id:null,title,summary:null,started_ms:r.from_ms+1000,ended_ms:r.from_ms+5000,sources:'microphone',revision:1,processing_state:'transcribed',recording_sources:[],coarse_segments:[],precise_segments:[]}]});}));
 }
 if(r.type==='calendar_days')return {type:r.type,days:[today]};
 if(r.type==='calendar_adjacent')return {type:r.type,newer_ms:null,older_ms:null};
 if(r.type==='moments')return {type:r.type,moments:[]};
 if(r.type==='cloud_status')return {type:r.type,queues:[]};
 if(r.type==='people')return {type:r.type,people:[]};
 if(r.type==='models')return {type:r.type,state:{phase:'ready',speaker_phase:'ready',progress_percent:100}};
 return {type:r.type,state,items:[],tasks:[]};
},{shouldMockEvents:true});
const root=createRoot(document.getElementById('root'));
const settle=async(fn=()=>{})=>act(async()=>{await fn();await new Promise(r=>setTimeout(r,0));});
try {
 await settle(()=>root.render(React.createElement(App)));
 assert.equal(requests[0].include_materials,true,'map and records come from a single read');
 assert.equal(requests.length,1,'initial status refresh joins the in-flight date read');
 await settle(()=>window.dispatchEvent(new Event('focus')));
 assert.equal(requests.length,1,'focus does not duplicate a same-day read');
 await settle(()=>pending.shift()('current-snapshot'));
 assert.equal(requests.length,1,'first idle observation does not invalidate current day');
 assert.equal(maxActive,1);
 assert(document.body.textContent.includes('current-snapshot'),'post-status snapshot becomes visible');
 let staleWasShown=false;
 const observer=new MutationObserver(()=>{staleWasShown ||= document.body.textContent.includes('stale-after-mutation');});
 observer.observe(document.getElementById('root'),{subtree:true,childList:true,characterData:true});
 await settle(()=>emit('loppi-moment-changed'));
 const before=requests.length;
 await settle(()=>emit('loppi-moment-changed'));
 assert.equal(requests.length,before,'second mutation queues one trailing read');
 await settle(()=>pending.shift()('stale-after-mutation'));
 assert.equal(requests.length,before+1,'mutation obtains a fresh snapshot after current query');
 assert(!staleWasShown,'response captured before mutation never reaches the view');
 await settle(()=>pending.shift()('fresh-after-mutation'));
 assert(document.body.textContent.includes('fresh-after-mutation'));
 assert.equal(maxActive,1);
 observer.disconnect();
 console.log('timeline refresh: same-day coalescing, immediate stale-response invalidation and serial fresh read passed');

 // Production App with the same IPC boundary. Vary only the response order.
 const q = selector => document.querySelector(selector);
 const phase = (name, sequence, observation_floor) => settle(() => emit('loppi-lifecycle',{phase:name,sequence,observation_floor,message:'Resource temporarily unavailable (os error 35)'}));
 const snapshot = (sequence,nextState=state) => ({sequence,state:nextState,error:null,appearance:nextState?.microphone_recording?'listening':'sleeping',mode:'top',control:nextState?.microphone_recording?'pause':'resume'});
 const entry = (sequence,nextState) => settle(() => emit('loppi-entry-snapshot',snapshot(sequence,nextState)));
 const focus = () => settle(()=>window.dispatchEvent(new Event('focus')));
 const wait = (ms) => settle(()=>new Promise(resolve=>setTimeout(resolve,ms)));
 const deferred = () => Promise.withResolvers();
 const success = {type:'timeline',gaps:[],items:[{id:'confirmed',title:'synthetic confirmed',manual_range_id:null,started_ms:today+1000,ended_ms:today+2000,sources:'microphone',processing_state:'transcribed',recording_sources:[],coarse_segments:[],precise_segments:[]}]};
 const offline = 'Resource temporarily unavailable (os error 35)';
 const trace = [], order = [];
 let reads, observations, faults, mountAt;
 async function start(options={}) {
  await settle(()=>root.render(null));
  clearMocks();
  reads=observations=0;
  trace.length=order.length=0;
  faults=options.faults??0;
  mockIPC((command,args)=>{
   order.push(command==='core_request'?args.request.type:command);
   if(command==='desktop_lifecycle')return {sequence:0,phase:options.phase??'running',message:'',observation_floor:options.floor};
   if(command==='startup_trace'){
    assert.deepEqual(Object.keys(args).sort(),['elapsedMs','phase']);
    assert(Number.isSafeInteger(args.elapsedMs));
    trace.push(args.phase);
    if(options.traceBlocked)return new Promise(()=>{});
    if(options.traceRejected)throw Error(offline);
    return;
   }
   if(command==='entry_snapshot'){
    observations++;
    return options.bridge?.promise ?? options.cached ?? snapshot(observations);
   }
   if(command==='onboarding_status')return {completed:true};
   if(command==='privacy_status')return {microphone:1,screen_and_system_audio:1};
   if(command==='login_item_status')return 1;
   if(command!=='core_request')return null;
   const r=args.request;
   if(options.dayRead){
    const result=options.dayRead(r);
    if(result!==undefined)return result;
   }
   if(r.type==='timeline'){
    reads++;
    if(reads===1&&options.first)return options.first.promise;
    if(faults>0){faults--;throw Error(offline);}
    return success;
   }
   if(options.auxBlocked&&['models','cloud_status','calendar_days','moments'].includes(r.type))return new Promise(()=>{});
   if(r.type==='calendar_days')return {type:r.type,days:[today]};
   if(r.type==='calendar_adjacent')return {type:r.type,newer_ms:null,older_ms:null};
   if(r.type==='moments')return {type:r.type,moments:[]};
   if(r.type==='cloud_status')return {type:r.type,queues:[]};
   if(r.type==='models')return {type:r.type,state:{phase:'ready'}};
   return {type:r.type,items:[],tasks:[],ranges:[],generation:0};
  },{shouldMockEvents:true});
  mountAt=performance.now();
  await settle(()=>root.render(React.createElement(App)));
 }
 const card = () => q('.event-card')?.textContent.includes('synthetic confirmed');
 const noFalseAlarm = () => {
  assert(!q('.connection-status')&&!q('.connection-banner'));
  assert.doesNotMatch(document.body.textContent,/Resource temporarily unavailable|os error|这一天没有记录/);
 };
 await start({traceBlocked:true,auxBlocked:true});
 assert(card(),'logging, calendar, moments and model reads cannot hold the first event');
 assert.equal(reads,1);
 assert.equal(observations,1);
 assert(order.indexOf('timeline') < order.indexOf('models'));
 assert(!order.includes('gui_ready'));
 await wait(100);
 assert(trace.includes('shell')&&trace.includes('timeline_ready'));
 await start({faults:1,traceRejected:true});
 assert(!card()); noFalseAlarm();
 await entry(2);
 await wait(330);
 assert(card()); assert.equal(reads,2);
 assert(performance.now()-mountAt < 1000,'first transient read recovers in under one second');
 await wait(100);
 assert(trace.includes('timeline_retry')&&trace.includes('timeline_recovered'));
 assert.equal(trace.filter(p=>p==='timeline_ready').length,1);
 await start({faults:1});
 await focus();
 assert(card()); await wait(320);
 assert.equal(reads,2,'focus cancels the pending automatic retry');
 await start({faults:1});
 await entry(3,{...state,revision:2});
 assert(card()); assert.equal(reads,2);
 const slow=deferred();
 await start({first:slow});
 await entry(2);
 await wait(100);
 assert(!card()); noFalseAlarm();
 await settle(()=>slow.reject(Error(offline)));
 await wait(350);
 assert(card()); assert.equal(reads,2);
 const stale=deferred();
 await start({first:stale});
 await entry(3,{...state,revision:4});
 await settle(()=>stale.reject(Error(offline)));
 assert(card()); assert(trace.includes('timeline_stale'));
 assert.equal(reads,2); noFalseAlarm();
 const late=deferred();
 await start({bridge:late});
 await entry(4);
 await settle(()=>late.reject(Error(offline)));
 assert(card()); noFalseAlarm();
 assert(!q('.capture-status-wrap .detail-load-error'));
 const early=deferred();
 await start({bridge:early});
 await settle(()=>early.reject(Error(offline)));
 assert(q('.capture-status-wrap .detail-load-error')); noFalseAlarm();
 await entry(3);
 assert(!q('.capture-status-wrap .detail-load-error'));
 await start({phase:'connecting',faults:1});
 await phase('disconnected',2);
 await phase('running',3);
 assert(card()&&reads===2,'reconnect alone triggers an immediate read of the failed day');
 await start({phase:'connecting',faults:1});
 noFalseAlarm();
 await phase('disconnected',2);
 await settle(()=>emit('loppi-entry-snapshot',{...snapshot(3,null),error:offline}));
 assert.equal(document.querySelectorAll('.connection-status button').length,1);
 assert(!q('.detail-load-error')&&!q('.connection-banner'));
 assert.doesNotMatch(document.body.textContent,/os error|Resource temporarily unavailable/);
 await phase('running',3);
 assert(card(),'reconnect triggers the failed target immediately');
 await entry(4);
 noFalseAlarm();
 await start();
 await phase('connecting',2); await phase('running',3);
 assert.equal(reads,1,'a healthy timeline does not refetch on a lifecycle notification');
 await start({faults:1});
 await phase('updating',4);
 const during=order.length;
 await focus(); await wait(320);
 assert.equal(reads,1,'update cancels pending read retries');
 assert.deepEqual(order.slice(during).filter(c=>['timeline','models','cloud_status','entry_snapshot','draft_clears'].includes(c)),[]);
 await phase('running',5);
 assert(card()); assert.equal(reads,2,'rollback resumes the current day once');
 await start({faults:1});
 await settle(()=>q('.nav-button[aria-label="设置"]').click());
 await wait(320);
 assert.equal(reads,1,'retry is invalid after switching pages');
 await settle(()=>q('.nav-button[aria-label="时间线"]').click());
 assert(card());
 await start({faults:100});
 await wait(310); await wait(560); await wait(810); await wait(1060); await wait(350);
 assert.equal(reads,5,'bounded retries do not create a permanent foreground poll');
 assert(q('#day-records .detail-load-error button'));
 faults=0;
 await settle(()=>q('#day-records .detail-load-error button').click());
 assert(card()); noFalseAlarm();
 // On an empty today, neither an unread moment nor a failed previous-month
 // lookup is proof of emptiness. A retry must belong to the still-selected day.
 const now=new Date(today);
 const previousMonth=new Date(now.getFullYear(),now.getMonth(),0).getTime();
 const previousCard={...success,items:[{...success.items[0],started_ms:previousMonth+1000,ended_ms:previousMonth+2000}]};
 function emptyToday(dependency, failures=1){
  const dates=[];
  let attempts=0;
  return {dates,attempts:()=>attempts,dayRead(r){
   if(r.type==='timeline'){
    dates.push(r.from_ms);
    return r.from_ms===today?{type:r.type,gaps:[],items:[]}:previousCard;
   }
   if(r.type==='calendar_days')return {type:r.type,days:[]};
   if(r.type===dependency && r.from_ms===today && ++attempts<=failures)throw Error(offline);
   if(r.type==='calendar_adjacent')return {type:r.type,newer_ms:r.from_ms===today?null:today,older_ms:r.from_ms===today?previousMonth:null};
  }};
 }
 for(const dependency of ['calendar_adjacent','moments']){
  const scenario=emptyToday(dependency);
  await start(scenario);
  assert(!q('.list-empty')&&!card(),'no premature empty state on a transient '+dependency+' failure');
  await wait(350);
  assert(card()&&q('.date-today'),dependency+' must recover the last available day');
  assert.deepEqual(scenario.dates,[today,previousMonth]);
  assert.equal(scenario.attempts(),2,'only the failed dependency retries');
 }
 const delayedGrid=emptyToday('calendar_adjacent');
 await start({dayRead:r=>r.type==='calendar_days'?new Promise(()=>{}):delayedGrid.dayRead(r)});
 await wait(350);
 assert(card(),'a pending month grid cannot prevent fallback after adjacent recovery');
 const permanent=emptyToday('moments',0);
 await start({dayRead:r=>{if(r.type==='moments')throw Error('invalid_range: test');return permanent.dayRead(r);}});
 assert(q('.list-empty')&&q('.detail-load-error'),'non-transient errors settle with a retry control');
 assert.equal(order.filter(name=>name==='moments').length,1);
 const pageChange=emptyToday('calendar_adjacent');
 await start(pageChange);
 await settle(()=>q('.nav-button[aria-label="设置"]').click());
 await wait(330);
 assert.equal(pageChange.attempts(),1);
 assert.deepEqual(pageChange.dates,[today]);
 const chosen=emptyToday('moments');
 await start(chosen);
 await settle(()=>q('[aria-label="上一个有记录的日期"]').click());
 assert(card());
 await settle(()=>q('.date-today').click());
 await wait(340);
 assert.deepEqual(chosen.dates,[today,previousMonth,today]);
 assert(q('.list-empty')&&!card(),'explicit return to today cannot be overridden by an old fallback');
 const cleaned=emptyToday('calendar_adjacent');
 await start(cleaned);
 await entry(3,{...state,cleanup_generation:2});
 await wait(330);
 assert.deepEqual(cleaned.dates,[today,today,previousMonth]);
 assert.equal(cleaned.attempts(),2,'the cancelled pre-cleanup read cannot retry');
 const exhausted=emptyToday('calendar_adjacent',3);
 await start(exhausted);
 await wait(850);
 assert(q('.list-empty')&&!card(),'sustained failures must settle');
 assert.equal(exhausted.attempts(),3,'initial fallback is bounded');
 await focus();
 assert(card(),'a later successful refresh can finish the unresolved previous-month lookup');
 console.log('initial fallback: isolated moments/adjacent failure, cross-month recovery, user choice, cleanup, bounded retries and focus passed');

 // A status or live tail from the previous host must not be resurrected by
 // reconnect, a failed install or cancellation of an unconfirmed exit.
 const live={...state,paused_intent:false,capture_state:'recording',microphone_recording:true,microphone_phase:'recording'};
 const tail={...success,items:[],materials:[{...success.items[0],id:null,title:null,processing_state:'raw_audio',recording_sources:['microphone']}]};
 const dayWithHistory=(todayRows)=>r=>{
  if(r.type==='timeline')return r.from_ms===today?todayRows:previousCard;
  if(r.type==='calendar_adjacent')return {type:r.type,newer_ms:null,older_ms:r.from_ms===today?previousMonth:null};
 };
 const unsorted={...tail,materials:tail.materials.map(m=>({...m,recording_sources:[]}))};
 await start({dayRead:dayWithHistory(unsorted)});
 assert(card()&&q('.date-today'),'a raw-only day must not hide earlier records');
 await settle(()=>q('.date-today').click());
 assert(q('.day-map-event.raw')&&!q('.event-card')&&q('.record-count').textContent==='0','return to material-only today for map access');
 await start({dayRead:dayWithHistory(tail)});
 assert(!q('.date-today'),'a live Core tail preserves today even before the status bridge');
 await start({cached:snapshot(7,live),dayRead:dayWithHistory(unsorted)});
 assert(!q('.date-today'),'active capture keeps today before the first sealed block');
 const {putDraft,forgetDraft}=await import('../src/detail-drafts.ts');
 const {DraftDialogs}=await import('../src/DraftControls.tsx');
 const original=unsorted.materials[0];
 const note={at:original.started_ms,key:'raw-draft',item:original,value:'unsaved fixture'};
 await settle(()=>putDraft(note));
 let rawReads=0;
 await start({dayRead:r=>{
  if(r.type==='timeline') {
   if(!r.include_materials)return {...unsorted,materials:[]};
   ++rawReads;
  }
  return dayWithHistory(unsorted)(r);
 }});
 assert(!q('.date-today') && q('.draft-mark'),'draft overlays the material without losing today');
 assert(!document.body.textContent.includes(note.value),'no unsaved text on timeline');
 const beforeLocate=rawReads;
 let located;
 await settle(()=>root.render(React.createElement(DraftDialogs,{control:{mode:'list',setMode:()=>{}},open:(_,item)=>{located=item}})));
 await settle(()=>q('.draft-link').click());
 assert.equal(rawReads,beforeLocate+1,'draft revalidation explicitly requests map material');
 assert.deepEqual(located,original,'recover the source of a draft created on map-only material');
 await settle(()=>forgetDraft(note));
 const withLive={cached:snapshot(7,live),dayRead:r=>r.type==='timeline'?tail:undefined};
 const assertLive=(expected,why)=>{
  assert.equal(!!q('.capture-status.recording'),expected,why+' status');
  assert.equal(!!q('.event-card.is-recording'),expected,why+' tail');
  assert.equal(!!q('.day-map-event.is-recording'),expected,why+' map');
 };
 for(const phases of [['connecting'],['updating'],['stopping','unconfirmed','continuing']]){
  await start(withLive);
  assertLive(true,'confirmed initial host');
  let seq=1;
  for(const name of phases)await phase(name,seq++);
  await phase('running',seq++);
  assertLive(false,'old cache on return from '+phases.join('/'));
  await entry(7,live);
  assertLive(false,'replayed same sequence');
  await entry(8,live);
  assertLive(true,'new observation');
 }
 const delayedStatus=deferred();
 await start({...withLive,bridge:delayedStatus});
 await entry(7,live);
 await phase('connecting',1,10);
 await phase('running',2,10);
 await settle(()=>delayedStatus.resolve(snapshot(9,live)));
 await entry(10,live);
 assertLive(false,'delayed bridge result and equal floor');
 await entry(11,live);
 assertLive(true,'first observation newer than host floor');
 await start({...withLive,phase:'connecting',floor:6});
 assertLive(false,'initial handshake');
 await phase('running',1,6);
 assertLive(true,'first valid observation may precede initial running');
 await start({...withLive,phase:'connecting'});
 await phase('running',1);
 assertLive(true,'first valid observation with no prior lifecycle floor');
 await start(withLive);
 await phase('connecting',1,8);
 await entry(9,live);
 await phase('running',2,8);
 assertLive(true,'fresh host observation delivered before running');
 await start(withLive);
 await entry(9,live);
 await phase('connecting',1,8);
 await phase('running',2,8);
 assertLive(true,'the newer observation can arrive before the invalidation message');
 await start(withLive);
 await settle(async()=>{
  await emit('loppi-lifecycle',{phase:'connecting',sequence:1,message:'',observation_floor:8});
  await emit('loppi-lifecycle',{phase:'running',sequence:2,message:'',observation_floor:8});
 });
 assertLive(false,'batched lifecycle transitions must invalidate a cached observation');
 await entry(9,live);
 assertLive(true,'observation after a batched transition');
 console.log('observation floor: reconnect, failed install, quit cancellation, late cache, repeated sequence and initial handshake passed');
 // The day map still opens the exact source to play it or create an event.
 const {TimelineView}=await import('../src/TimelineView.tsx');
 const date=new Date(2020,0,15);
 const source={...success.items[0],id:null,title:null,started_ms:date.getTime()+3000,ended_ms:date.getTime()+6000,processing_state:'fit_retrying',fit_state:'fit_retrying',has_audio:true};
 let selected;
 await settle(()=>root.render(React.createElement(TimelineView,{date,items:[],materials:[source],gaps:[],moments:[],recordingState:null,loading:false,onSelect:item=>{selected=item}})));
 assert(!q('.event-card'));
 await settle(()=>q('.day-map-event.raw').click());
 assert.deepEqual(selected,source);
 console.log('startup: primary read, deferred IPC, bounded read recovery, stale responses, overlay, update and navigation passed');
} finally {
 await settle(()=>root.unmount());
 clearMocks(); dom.window.close();
}

// Real App. Synthetic IPC and a virtual foreground clock.
import assert from 'node:assert/strict';
import { registerHooks, createRequire } from 'node:module';
import { readFileSync, existsSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import ts from 'typescript';

const requireTest = createRequire(import.meta.url);
const { JSDOM } = requireTest('jsdom');
const dom = new JSDOM('<div id="root"></div>', { url: 'http://localhost/', pretendToBeVisual: true });
for (const name of ['window', 'document', 'Node', 'HTMLElement', 'HTMLDialogElement','HTMLButtonElement', 'HTMLTextAreaElement', 'Event', 'MouseEvent', 'KeyboardEvent', 'MutationObserver']) globalThis[name] = dom.window[name];
HTMLDialogElement.prototype.showModal=function(){this.setAttribute('open','')};
HTMLDialogElement.prototype.close=function(){this.removeAttribute('open')};
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
globalThis.ResizeObserver = class { observe() {} disconnect() {} };
window.isTauri = true;
globalThis.isTauri = true;
globalThis.requestAnimationFrame = dom.window.requestAnimationFrame.bind(dom.window);
globalThis.cancelAnimationFrame = dom.window.cancelAnimationFrame.bind(dom.window);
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
const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { mockIPC, clearMocks } = await import('@tauri-apps/api/mocks');
const { emit } = await import('@tauri-apps/api/event');
const { default: App } = await import('../src/App.tsx');
const state = { revision: 1, enabled_intent: true, paused_intent: true, storage_paused: false, microphone_enabled: true, system_enabled: true, capture_state: 'paused', microphone_phase: 'idle', system_phase: 'idle', microphone_recording: false, system_recording: false };
const intervals=new Map();
const nativeNow=Date.now;let now=nativeNow();Date.now=()=>now;
let counter=0, generation=0, sequence=0, requests=0, phase='ready', mode='error', release;
const day=new Date(now).setHours(0,0,0,0);
const event={id:'synthetic',title:'测试事件',started_ms:day,ended_ms:day+600000,sources:'both',processing_state:'unorganized',coarse_segments:[],precise_segments:[]};
const row={id:'sample',source:'microphone',started_ms:day,ended_ms:day+5000,text:'old transcript'};
let lateSearch, lateEvent, searchCount=0, blockEvent=false, valid=true;
document.hasFocus=()=>true;
window.setInterval=(fn,ms)=>{intervals.set(++counter,{fn,ms});return counter;};
window.clearInterval=(id)=>intervals.delete(id);
let submitted, scope, staleDay, nextDay, staleMoments;
let dayMode='normal';
const oldNote={id:'old-note',kind:'comment',anchor_ms:day,text:'old note'};
const manual={id:null,manual_range_id:'actual-run',started_ms:day,ended_ms:day+30000,sources:'microphone'};
const samples=[
  {id:'historical',person_id:'synthetic',source:'system',started_ms:day,ended_ms:day+4000,revision:14,audio_available:true},
  {id:'current',person_id:'synthetic',source:'microphone',started_ms:day+5000,ended_ms:day+9000,revision:17,audio_available:false},
];
const person=(name)=>({id:'synthetic',display_name:name,sample_count:samples.length,created_ms:0,revision:generation+1,enrollment_pending:false});
// Real NativeAudio and both React players, synthetic chunks and native IPC.
let epoch=0, lifecycleSequence=0, activeContext=0, nextContext=0, buffer=0;
const output=[], chunks=[];
const transition=phase=>emit('loppi-lifecycle',{phase,sequence:++lifecycleSequence,playback_epoch:epoch,message:''});
const teardown=()=>{activeContext=0;epoch++;};
mockIPC((command,args)=>{
  if(command==='desktop_lifecycle')return {sequence:lifecycleSequence,phase:'running',playback_epoch:epoch,message:''};
  if(command==='playback_output'){
    const c=args.command;
    output.push(c);
    if(c.type==='open'){activeContext=++nextContext;return {context:activeContext};}
    if(c.context!==activeContext)throw Error('playback_stale');
    if(c.type==='resume')return {clock:0};
    if(c.type==='load')return {buffer:++buffer,clock:0,duration:Number(c.wav),numberOfChannels:1,sampleRate:48000};
    if(c.type==='schedule')return {when:c.when};
    if(c.type==='close')activeContext=0;
    return {};
  }
  if (command==='onboarding_status')return {completed:true};
  if (command==='entry_snapshot')return {sequence:++sequence,state:{...state,cleanup_generation:generation},error:null,mode:'top',appearance:'sleeping',control:'resume',detail:null,notice:null};
  if (command==='privacy_status')return {microphone:1,screen_and_system_audio:1,tap_required:false,tap_ready:true};
  if (command==='login_item_status')return 1;
  if (command!=='core_request')return null;
  const type=args.request.type;
  if(type==='playback_chunk'){
    const {from_ms,to_ms}=args.request;
    chunks.push(args.request);
    return {type,has_audio:true,wav_base64:String((to_ms-from_ms)/1000),next_audio_ms:null};
  }
  if(type==='voice_samples')return {type,samples:[...samples]};
  if(type==='remove_voice_sample'){
    submitted=args.request;
    samples.shift();
    return {type:'ok'};
  }
  if(type==='rename_person'){
    submitted=args.request;
    return {type:'error',code:'revision_conflict',message:'simulated'};
  }
  if(type==='people'){
    requests++;
    if(mode==='error')return {type:'error',code:'query_timeout',message:'simulated'};
    if(mode==='hold')return new Promise(resolve=>{release=()=>resolve({type,people:[person('old')]});});
    return {type,people:[person(mode)]};
  }
  if(type==='calendar_days')return {type,days:[]};
  if(type==='calendar_adjacent')return {type,newer_ms:null,older_ms:null};
  if(type==='search'){
    searchCount++;
    const hits=searchCount===3?[{kind:'precise',item_id:row.id,...row,owner:manual}]:[{kind:'coarse',item_id:row.id,...row}];
    if(searchCount===2)return new Promise(resolve=>{lateSearch=()=>resolve({type,hits})});
    return {type,hits};
  }
  if(type==='detail_window'){
    scope=args.request.query.scope;
    return {type:'event',event:{...event,...manual,precise_segments:[{...row,revision:1}]},cleanup_generation:generation,
      window:{before:null,after:null,target:'matched',matched_id:row.id,hidden_coarse:[]}};
  }
  if(type==='session_speakers')return {type,speakers:[]};
  if(type==='event_detail'){
    const value={type:'event',event:{...event,coarse_segments:valid?[row]:[]},cleanup_generation:generation};
    if(blockEvent)return new Promise(resolve=>{lateEvent=()=>resolve(value)});
    return value;
  }
  if(type==='draft_clears'){
    const ranges=!valid&&args.request.generation<generation
      ? [{generation:generation-1,from_ms:day,to_ms:event.ended_ms,sources:'both'}]
      : [];
    return {type,generation,ranges};
  }
  if(type==='detail_valid'||type==='playback_valid')return {type,valid};
  if(type==='timeline'){
    const oldDay={type,items:[{...event,preview:{source:'microphone',is_precise:true,text:'sensitive excerpt'}}],gaps:[]};
    if(dayMode==='stale')return new Promise(resolve=>{staleDay=()=>resolve(oldDay)});
    if(dayMode==='wait')return new Promise(resolve=>{nextDay=()=>resolve({type:'error',code:'query_timeout',message:'simulated'})});
    if(dayMode==='empty')return {type,items:[],gaps:[]};
    if(dayMode==='lateMoments')return {type,items:[{...event,title:'fresh event'}],gaps:[]};
    return oldDay;
  }
  if(type==='moments'){
    if(dayMode==='lateMoments')return new Promise(resolve=>{staleMoments=()=>resolve({type,moments:[oldNote]})});
    return {type,moments:dayMode==='showNotes'?[oldNote]:[]};
  }
  if(type==='cloud_status')return {type,queues:[]};
  if(type==='models')return {type,state:{phase:'ready',speaker_phase:phase,progress_percent:100}};
  return {type,state,items:[],tasks:[],samples:[]};
},{shouldMockEvents:true});
const root=createRoot(document.getElementById('root'));
const settle=async(fn)=>act(async()=>{await fn();await new Promise(resolve=>setTimeout(resolve,0));});
const focus=()=>{now+=500;window.dispatchEvent(new Event('focus'));};
const q=selector=>document.querySelector(selector);
const open=label=>settle(()=>q('.nav-button[aria-label="'+label+'"]').click());
const tick=ms=>settle(()=>{now+=5000;for(const clock of [...intervals.values()])if(ms%clock.ms===0)clock.fn();});
try {
  await settle(()=>root.render(React.createElement(App)));
  for(let i=1;i<=120;i++)await tick(i*5_000);
  assert.equal(requests,0,'no People projection on the focused timeline over 600 s');
  await open('人物库');
  assert.equal(requests,1);assert(q('.people-list .detail-load-error'));
  assert(!q('.people-list .list-empty'));
  mode='active';await settle(()=>q('.people-list .detail-load-error button').click());
  assert.match(q('.people-list').textContent,/active/);
  mode='error';await settle(focus);
  assert.match(q('.people-list').textContent,/未能刷新/);
  assert.match(q('.people-list').textContent,/active/);
  mode='hold';await settle(focus);
  const waiting=requests;
  await settle(focus); assert.equal(requests,waiting,'overlapping focus joins the in-flight request');
  generation++;mode='fresh';await settle(focus);
  assert.match(q('.people-list').textContent,/fresh/);
  await settle(release);
  assert(!q('.people-list').textContent.includes('old'),'old response after cleanup is ignored');
  const beforePhase=requests;
  phase='loading';await tick(5000);
  assert.equal(requests,beforePhase+1,'speaker model changes invalidate the active library');
  await open('时间线');mode='hold';await open('人物库');await open('时间线');
  const final=requests;
  await settle(release);await tick(30000);await settle(focus);
  assert.equal(requests,final,'closing the library removes polling and focus reads');
  const input=async (el,value)=>settle(()=>{
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(el),'value').set.call(el,value);
    el.dispatchEvent(new Event('input',{bubbles:true}));
  });
  mode='editor';await open('人物库');
  await settle(()=>q('.people-list-row').click());
  assert.match(q('.person-profile').textContent,/2 个声纹样例/);
  const sampleRows=()=>[...document.querySelectorAll('.voice-sample-row')];
  assert.equal(sampleRows().length,2);
  assert.doesNotMatch(sampleRows()[0].textContent,/未用于识别/);
  assert.doesNotMatch(sampleRows()[1].textContent,/未用于识别/);
  assert.equal(q('[aria-label="播放样例 1"]').disabled,false);
  assert.equal(q('[aria-label="播放样例 2"]').disabled,true);
  assert(!q('.people-page input[type=checkbox],.people-page [role=switch]'));
  const sampleButton=()=>q('.sample-play-button');
  const schedules=()=>output.filter(c=>c.type==='schedule');
  await settle(()=>sampleButton().click());
  assert(q('[aria-label="停止播放样例 1"]'));
  assert.equal(schedules().length,1);
  const sampleContext=activeContext;
  // React can receive only the final phase after an update fails.
  teardown();
  await settle(async()=>{await transition('updating');await transition('running');});
  assert(q('[aria-label="播放样例 1"]'));
  assert.equal(schedules().length,1,'the voice sample cannot resume by itself');
  assert(output.some(c=>c.type==='close'&&c.context===sampleContext));
  await settle(()=>sampleButton().click());
  assert(activeContext>sampleContext);
  assert.equal(schedules().at(-1).context,activeContext);
  await settle(()=>sampleButton().click());
  await settle(()=>q('[aria-label="删除样例 1"]').click());
  const confirmDelete=()=>[...document.querySelectorAll('dialog button')].find(el=>el.textContent==='确认删除');
  assert.match(q('dialog').textContent,/不再用于识别/);
  await settle(()=>confirmDelete().click());
  assert.deepEqual(submitted,{type:'remove_voice_sample',sample_id:'historical',expected_revision:14});
  assert.equal(sampleRows().length,1);
  assert.doesNotMatch(sampleRows()[0].textContent,/未用于识别/);
  await settle(()=>q('.person-name-button').click());
  await input(q('.person-name-editor input'),'preserve me');
  const expectedRevision=generation+1;
  generation++;await settle(focus);
  assert.equal(q('.person-name-editor input').value,'preserve me','rename survives a directory reset');
  await settle(()=>q('.person-name-editor form,form.person-name-editor').dispatchEvent(new Event('submit',{bubbles:true,cancelable:true})));
  assert.equal(submitted.expected_revision,expectedRevision,'rename still checks the pre-cleanup revision');
  assert.equal(q('.person-name-editor input').value,'preserve me','a conflict never discards the draft');
  await open('时间线');
  const search=async()=>{
    await input(q('input[type=search]'),'old');
    await settle(()=>q('.transcript-search form').dispatchEvent(new Event('submit',{bubbles:true,cancelable:true})));
  };
  await search();
  assert(q('.transcript-search li'));
  generation++;await settle(focus);
  assert(!q('.transcript-search li'),'a remote cleanup invalidates search hits before another search');
  await search();
  assert(lateSearch);
  generation++;await settle(focus);
  await settle(lateSearch);
  assert(!q('.transcript-search li'),'late pre-cleanup search results must stay discarded');
  await search();await settle(()=>q('.transcript-search li button').click());
  assert.equal(scope.manual_range_id, manual.manual_range_id,'a precise result chooses its true owner over the overlapping visible event');
  await settle(focus);
  assert.equal(q('.transcript-row.is-current')?.dataset.segment,row.id,'a timeline refresh cannot replace the hidden owner');
  await settle(()=>q('.detail-header [aria-label="关闭详情"]').click());
  await settle(()=>q('.event-card').click());
  const drawer=q('.detail-drawer'), list=q('.transcript-list'), note=q('.note-composer textarea');
  assert(drawer && note && list);
  await input(note,'unsaved');list.scrollTop=72;
  const control=()=>q('.detail-drawer .play-button');
  const slider=()=>q('[aria-label="定位录音"]');
  const play=async()=>{
    const count=schedules().length;
    await settle(()=>control().click());
    assert.equal(schedules().length,count+1,'manual playback must reach a working audio context');
    assert.equal(control().getAttribute('aria-label'),'暂停播放');
  };
  await settle(()=>slider().dispatchEvent(new KeyboardEvent('keydown',{key:'ArrowRight',bubbles:true})));
  assert.equal(Number(slider().value),day+1000);
  await play();
  // An ordinary reconnect does not tear down native audio.
  const connectedContext=activeContext;
  await settle(()=>transition('connecting'));
  await settle(()=>transition('running'));
  assert.equal(activeContext,connectedContext);
  assert.equal(control().getAttribute('aria-label'),'暂停播放');
  for(const phases of [['stopping','unconfirmed','continuing'],['updating'],[]]){
    const oldContext=activeContext, scheduled=schedules().length;
    teardown();
    for(const phase of phases){
      await settle(()=>transition(phase));
      assert(control().disabled,'the retained drawer cannot issue playback during teardown');
    }
    // Empty phase list represents only the final running snapshot arriving.
    await settle(()=>transition('running'));
    assert(output.some(c=>c.type==='close'&&c.context===oldContext));
    assert.equal(control().getAttribute('aria-label'),'播放录音');
    assert.equal(q('.detail-drawer'),drawer);
    assert.equal(q('.note-composer textarea').value,'unsaved');
    const position=Number(slider().value);
    assert(position>=day+1000,'the playhead must not rewind on native teardown');
    assert.equal(schedules().length,scheduled,'recovery cannot auto-play');
    assert.equal(activeContext,0,'a fresh native context is opened lazily');
    await play();
    assert(activeContext>oldContext);
    assert.equal(chunks.at(-1).from_ms,position,'a manual restart preserves the playhead');
    assert.equal(schedules().at(-1).context,activeContext);
  }
  await settle(()=>control().click());
  console.log('PASS: retained drawer and voice sample reopen only on demand after native teardown, preserving note and position');
  generation++;await settle(focus);
  assert.equal(q('.detail-drawer'),drawer,'an unrelated cleanup must not remount the active drawer');
  assert.equal(q('.note-composer textarea').value,'unsaved');
  assert.equal(q('.transcript-list').scrollTop,72);
  blockEvent=true;await settle(focus);assert(lateEvent);
  valid=false;blockEvent=false;generation++;await settle(focus);await settle(lateEvent);
  assert(!q('.transcript-row'),'cleanup of this scope also revokes late detail responses');
  dayMode='showNotes';await settle(focus);
  const oldCard=q('.event-card'), oldMoment=q('.day-map-moment');
  assert(oldCard && oldMoment);
  dayMode='stale';await settle(focus);assert(staleDay);
  dayMode='wait';generation++;await settle(focus);
  const assertRevoked=()=>{
    assert(!q('.event-card') && !q('.day-map-event') && !q('.day-map-moment'),'revoked cards and notes must not be clickable');
    assert.doesNotMatch(document.body.textContent,/测试事件|sensitive excerpt|old note/);
  };
  assertRevoked();assert(nextDay,'fresh reads do not wait for stale IPC');
  await settle(()=>{oldCard.click();oldMoment.click()});
  assert(!q('.detail-drawer'),'detached pre-cleanup cards cannot reopen old content');
  await settle(staleDay);assertRevoked();
  await settle(nextDay);assertRevoked();
  const retry=q('.event-list .detail-load-error button');assert(retry);
  dayMode='lateMoments';await settle(()=>retry.click());
  assert.match(q('.event-card').textContent,/fresh event/);assert(staleMoments);
  assert(!q('.day-map-moment'),'a successful timeline cannot revive old notes');
  dayMode='empty';generation++;await settle(focus);
  await settle(staleMoments);assertRevoked();
  console.log('PASS: People demand, 600 s idle, mixed sample list and deletion, retry, stale state, phase change, coalescing, cleanup and unmount');
} finally { await settle(()=>root.unmount());clearMocks();dom.window.close();Date.now=nativeNow; }

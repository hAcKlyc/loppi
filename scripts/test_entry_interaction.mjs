// npm ci && node scripts/test_entry_interaction.mjs
// Real React/widget/EntryRequests, mocked Tauri IPC; native policy is tested in test_native_entry.m.
import assert from 'node:assert/strict';
import { registerHooks, createRequire } from 'node:module';
import { readFileSync, existsSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import ts from 'typescript';

const requireTest = createRequire(import.meta.url);
const { JSDOM } = requireTest('jsdom');
const dom = new JSDOM('<div id="root"></div>', { url: 'http://localhost/' });
for (const name of ['window', 'document', 'HTMLElement', 'HTMLTextAreaElement', 'HTMLInputElement', 'CompositionEvent', 'Event', 'MouseEvent', 'KeyboardEvent']) globalThis[name] = dom.window[name];
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
// JSDOM exposes custom properties rather than resolving CSS lengths. Resolve
// only the numeric endpoint checked here; native/browser checks cover rendering.
const tokenSource=readFileSync(new URL('../src/tokens.css',import.meta.url),'utf8');
const visualTokens=Object.fromEntries([...tokenSource.matchAll(/--([\w-]+):\s*([^;]+);/g)].map(m=>[m[1],m[2].trim()]));
function computedLeft(element){
 let value=window.getComputedStyle(element).left;
 for(let i=0;i<20&&value.includes('var(');i++)value=value.replace(/var\(--([\w-]+)\)/g,(_,name)=>visualTokens[name]??'INVALID');
 value=value.replaceAll('calc','').replaceAll('px','');
 assert.match(value,/^[\d\s()+*\-/.]+$/,'Only resolved numeric geometry is evaluated');
 return Function('return ('+value+')')()+'px';
}
const style = document.createElement('style');
style.textContent = readFileSync(new URL('../src/entry.css', import.meta.url), 'utf8');
document.head.append(style);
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
    if (url.endsWith('.svg')) return { format: 'module', source: `export default ${JSON.stringify(url)}`, shortCircuit: true };
    if (url.endsWith('.css')) return { format: 'module', source: '', shortCircuit: true };
    if (url.endsWith('/Rabbit.tsx')) return { format: 'module', source: 'export function Rabbit(){return null}', shortCircuit: true };
    if (/\.tsx?$/.test(url)) return {
      format: 'module', shortCircuit: true,
      source: ts.transpileModule(readFileSync(fileURLToPath(url), 'utf8'), {
        compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext, jsx: ts.JsxEmit.ReactJSX },
      }).outputText,
    };
    return next(url, context);
  },
});
const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { mockIPC, mockWindows, clearMocks } = await import('@tauri-apps/api/mocks');
const { emit, listen } = await import('@tauri-apps/api/event');
const { FloatingWidget } = await import('../src/FloatingWidget.tsx');
const { CaptureStatus, useCaptureControl } = await import('../src/CaptureStatus.tsx');
const layouts = [], actions = [], focus = [], drags = [], coreRequests = [], targets = [];
let waitForRetry, shotCheck, pendingComment;
globalThis.isTauri = true;
let outcome = 'confirmed';
let mode = 'top';
let confirmFocus = true, sequence=1, down=false;
let session={epoch:0,enabled:true,opened_ms:null,pending:{}};
let state={state:null,error:null,appearance:'sleeping',control:'resume',detail:null,notice:null};
const publish=()=>emit('loppi-entry-snapshot',{...state,mode,sequence:++sequence,session});
const transition=open=>{
  session={...session,epoch:session.epoch+1,opened_ms:open?Date.now():null};
  return publish();
};
mockWindows('float');
mockIPC(async (command, args) => {
  if (command === 'entry_snapshot') return {...state,sequence,mode,session};
  if (command === 'entry_toggle')return transition(session.opened_ms===null);
  if (command === 'entry_feedback')return emit('loppi-entry-feedback',args.text);
  if (command === 'entry_layout') {
    layouts.push(args);
    if(args.epoch!==session.epoch)return null;
    if(args.view==='collapsed')session={...session,opened_ms:null};
    if (mode === 'floating') return { width: 68, height: 68, band: 0, top_band: 0, top_shift: 0, rabbit_x: 8, rabbit_y: 8, menu_y: down?68:8 };
    return { width: args.view === 'collapsed' ? 44 : 412, height: args.view === 'collapsed' ? 32 : 176, band: 32, top_band: 32, top_shift: args.feedback ? 178 : 296, rabbit_x: 8, rabbit_y: 2, menu_y: 8 };
  }
  if (command === 'entry_focus') { focus.push(args); return confirmFocus; }
  if (command === 'entry_screenshot_status') {
    assert.equal(args?.confirm,undefined,'cancellable lookups never submit consent');
    return shotCheck();
  }
  if (command === 'core_request') {
    coreRequests.push(args.request);
    return waitForRetry ?? {type:'ok'};
  }
  if (command === 'entry_action') {
    actions.push(args.action);
    if(args.action.kind==='comment' && pendingComment)return pendingComment;
    if(args.action.kind === 'screenshot') {
      assert.equal(layouts.at(-1).view,'collapsed','capture only happens after compact layout');
      const image_state={local:null,deepseek_original_v1:'pending',deepseek_original_paused_v1:'paused'}[args.action.screenshot_scope];
      return {outcome,response:{moment:{image_state}}};
    }
    return { outcome, message: 'simulated failure' };
  }
  if (command === 'privacy_status') return { screen_and_system_audio: 1 };
  if (command === 'entry_drag' || command === 'plugin:window|start_dragging') { drags.push({ command, args }); return; }
}, { shouldMockEvents: true });
// Tauri's mock broadcasts all event targets. Check registration separately:
// an unscoped listener receives the sibling WebView's projection as well.
const registrations=new Map();
const invokeMock=window.__TAURI_INTERNALS__.invoke;
window.__TAURI_INTERNALS__.invoke=(cmd,args,...rest)=>{
  if(cmd==='plugin:event|listen')registrations.set(args.event,args.target);
  return invokeMock(cmd,args,...rest);
};
const root = createRoot(document.getElementById('root'));
const settle = async (fn = () => {}) => act(async () => { await fn(); await new Promise(resolve => setTimeout(resolve, 0)); });
const activate=()=>settle(()=>transition(true));
const dismiss=()=>settle(()=>transition(false));
const native = (kind, value) => settle(() => kind===2?transition(false):kind===10?transition(session.opened_ms===null):emit('loppi-entry-native', { kind, value }));
const button = text => [...document.querySelectorAll('button')].find(b => b.textContent === text);
const click = element => { assert(element, 'target exists'); return settle(() => element.click()); };
const panel = () => document.querySelector('.notch-surface:not([data-view=collapsed])');
const escape = () => settle(() => document.activeElement.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true })));
try {
  await settle(() => root.render(React.createElement(FloatingWidget)));
  for(const event of ['loppi-entry-native','loppi-entry-feedback','loppi-entry-snapshot']) {
    assert.deepEqual(registrations.get(event),{kind:'Window',label:'float'},event+' must target this window only');
  }
  await native(1,1);
  assert(!panel() && focus.length===0 && actions.length===0,'pointer movement is inert');
  assert(!document.querySelector('.entry-rabbit'),'no hidden top trigger');
  await activate();
  assert(panel() && panel().dataset.ready==='true');
  const stale={...state,sequence,mode,session};
  await dismiss();
  await settle(()=>emit('loppi-entry-snapshot',stale));
  assert(!panel(),'old epoch cannot reopen the panel');
  await activate();
  const editor = () => document.querySelector('input[aria-label="留下评论"]');
  const enter = (options={}) => settle(() => editor().dispatchEvent(new KeyboardEvent('keydown', {key:'Enter', keyCode:13, bubbles:true, cancelable:true, ...options})));
  const type = value => settle(() => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(editor(), value);
    editor().dispatchEvent(new Event('input', {bubbles:true}));
  });
  assert.equal(document.activeElement, editor(), 'activation focuses persistent one-line editor after completion and activation');
  assert.equal(document.querySelectorAll('.notch-actions button').length, 2);
  assert(document.querySelector('.notch-wordmark').getAttribute('src').includes('wordmark-reversed.svg'));
  await click(button('重点'));
  assert(!panel(), 'action immediately collapses');
  assert(!document.querySelector('.entry-top .entry-rabbit'));
  assert.match(document.querySelector('[role=status]').textContent, /已标记/);
  await activate();
  assert(panel(), 'explicit click reopens');
  const count = layouts.length;
  const acquisitions = focus.length;
  await native(1, 1);
  assert.equal(layouts.length, count, 'repeated open is idempotent');
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 3300)); });
  assert(panel(), 'feedback expiry leaves panel open');
  assert.equal(focus.length, acquisitions, 'feedback layout never reacquires keyboard');
  await escape();
  await native(1, 1);
  assert(!panel(), 'residual hover cannot undo intentional dismissal');
  await native(7, 0);
  confirmFocus = false;
  await activate();
  const draftStart=session.opened_ms;
  const firstIntent = focus.at(-1).generation;
  assert.notEqual(document.activeElement, editor(), 'unconfirmed native activation cannot focus editor');
  await settle(() => emit('loppi-entry-native', {kind:9,value:1,generation:firstIntent}));
  assert.equal(document.activeElement, editor(), 'late actual activation focuses editor');
  await type('保留草稿');
  const beforeIME = actions.length;
  await settle(() => editor().dispatchEvent(new CompositionEvent('compositionstart', {bubbles:true})));
  await enter({isComposing:true});
  await enter({keyCode:229});
  assert.equal(actions.length,beforeIME,'IME confirmation never submits');
  await settle(() => editor().dispatchEvent(new CompositionEvent('compositionend', {bubbles:true})));
  await escape();
  await activate();
  await settle(() => emit('loppi-entry-native', {kind:9,value:1,generation:firstIntent}));
  assert.notEqual(document.activeElement, editor(), 'old focus cannot affect new panel');
  await settle(() => emit('loppi-entry-native', {kind:9,value:1,generation:focus.at(-1).generation}));
  assert.equal(document.activeElement,editor());
  assert.equal(editor().value,'保留草稿','Escape preserves draft');
  confirmFocus = true;
  outcome = 'rejected';
  await enter();
  assert(!panel(),'comment send collapses');
  const firstComment=actions.at(-1);
  assert.equal(firstComment.text,'保留草稿');
  assert.equal(firstComment.anchor_ms,draftStart,'first activation owns the draft anchor');
  await activate();
  assert.equal(editor().value,'保留草稿','failure retains draft');
  outcome='uncertain';
  await enter();
  const uncertainComment=structuredClone(actions.at(-1));
  await activate();
  assert(editor().readOnly,'unconfirmed request cannot be edited');
  assert.equal(editor().value,'保留草稿');
  outcome='confirmed';
  await click(document.querySelector('.comment-send'));
  assert.deepEqual(actions.at(-1),uncertainComment,'uncertain retry uses identical request');
  assert.equal(actions.at(-1).anchor_ms,firstComment.anchor_ms,'anchor survives failure/retry');
  await activate();
  assert.equal(editor().value,'','confirmed save clears draft');
  let saved;
  pendingComment = new Promise(resolve=>{saved=resolve;});
  await type('等待回执');
  await enter();
  await activate();
  const nextAnchor=session.opened_ms;
  assert(editor().readOnly);
  await settle(()=>saved({outcome:'confirmed'}));
  pendingComment=undefined;
  assert(!editor().readOnly);
  await type('新一条');
  await enter();
  assert.equal(actions.at(-1).anchor_ms,nextAnchor,'a late success keeps the new opening time');
  await activate();
  await type('外部收起保留');
  await native(2,0);
  assert(!panel());
  await activate();
  assert.equal(editor().value,'外部收起保留','outside dismissal retains draft');
  await escape();
  await activate();
  assert(panel(),'keyboard trigger reopens');
  assert.equal(document.activeElement,editor(),'keyboard opening also focuses editor');
  await listen('loppi-open-settings',({payload})=>targets.push(payload));
  const working={revision:1,enabled_intent:true,paused_intent:false,microphone_enabled:true,system_enabled:true,microphone_recording:true,system_recording:false,microphone_phase:'recording',system_phase:'unavailable'};
  const partial={sequence:2,mode,state:working,error:null,appearance:'partial',control:'pause',detail:'电脑声音暂不可用',notice:null};
  const paused={...partial,appearance:'sleeping',control:'resume',detail:null,state:{...working,microphone_recording:false,paused_intent:true,microphone_phase:'idle',system_phase:'idle',recording_schedule:{enabled:true,next_action:'stop',next_at_ms:Date.now()+10_000,next_start_ms:Date.now()+60_000}}};
  const observe=next=>settle(()=>{state=next;return publish();});
  await observe(partial);
  const permission='电脑声音录制授权需要重新验证';
  const permissionFault={...partial,state:{...working,system_permission_recheck:true,system_reason:'diagnostic only'}};
  await observe(permissionFault);
  assert(document.querySelector('.entry-message').textContent.includes(permission));
  const beforeHealth=actions.length;
  await click(document.querySelector('.entry-top .entry-rabbit'));
  await click(button('检查电脑声音'));
  assert.equal(targets.at(-1),'system');
  assert.equal(actions.length,beforeHealth,'rabbit and settings never trigger pause');
  await observe(paused);
  await activate();
  assert.match(document.querySelector('.entry-message').textContent,/下次自动开录/);
  assert.equal(button('查看计划'),undefined);
  assert.equal(actions.length,beforeHealth,'showing the plan never triggers resume');
  assert.match(document.querySelector('.entry-message').textContent,/手动暂停/);
  await observe({...paused,state:{...paused.state,recording_schedule:{...paused.state.recording_schedule,paused_by_schedule:true}}});
  assert.match(document.querySelector('.entry-message').textContent,/按计划暂停/);
  await observe(partial);
  await settle(async()=>{
    state={...paused,state:{...paused.state,revision:2}};
    await publish();
    button('暂停').click();
  });
  assert.equal(actions.at(-1).control,'pause','intent is bound to the rendered button');
  assert.equal(actions.at(-1).expected_revision,1);
  const shotCount=()=>actions.filter(a=>a.kind==='screenshot').length;
  const prompt=(scope,needs_confirmation=true)=>({scope,needs_confirmation});
  const cloud='deepseek_original_v1', queued='deepseek_original_paused_v1';
  const reopen=async()=>{if(!panel())await activate();};
  const ask=async()=>{await reopen(); await click(button('截图'));};
  let finishCheck;
  shotCheck=()=>new Promise(resolve=>{finishCheck=resolve;});
  await ask();
  await escape();
  await settle(()=>new Promise(resolve=>setTimeout(resolve,210)));
  assert.equal(document.querySelector('[role=dialog]'),null,'late check cannot reopen after Escape');
  await settle(()=>finishCheck(prompt('local',false)));
  assert.equal(shotCount(),0,'canceled preflight never captures');
  shotCheck=()=>prompt(cloud);
  await ask();
  assert.match(document.querySelector('[role=dialog]').textContent,/截图原图将发送给 DeepSeek/);
  assert.equal(document.activeElement,button('取消'));
  await escape();
  await ask();
  await click(button('取消'));
  assert.equal(shotCount(),0,'Escape and cancel never capture');
  for(const dismiss of ['cancel','Escape','switch']) {
    shotCheck=()=>prompt(cloud);
    await ask();
    shotCheck=()=>new Promise(resolve=>{finishCheck=resolve});
    await settle(()=>button('确认并截图').focus());
    await click(button('确认并截图'));
    assert.equal(document.activeElement,button('取消'),'checking restores safe keyboard target');
    assert.match(document.querySelector('[role=dialog]').textContent,/正在核对截图设置/);
    if(dismiss==='cancel') await click(button('取消'));
    if(dismiss==='Escape') await escape();
    if(dismiss==='switch') {
      await native(2,0); // switching the other window invalidates this session
    }
    await settle(()=>finishCheck(prompt(cloud)));
    assert.equal(shotCount(),0,'late status cannot commit after '+dismiss);
    assert.equal(document.querySelector('[role=dialog]'),null);
    shotCheck=()=>prompt(cloud);
    await ask();
    assert(button('确认并截图'),'the next shot still needs approval');
    await escape();
  }
  shotCheck=()=>{throw new Error('no status')};
  await ask();
  assert.match(document.querySelector('[role=dialog]').textContent,/无法核对/);
  shotCheck=()=>prompt(cloud);
  await click(button('重试'));
  shotCheck=()=>prompt(queued);
  await click(button('确认并截图'));
  assert.match(document.querySelector('[role=dialog]').textContent,/恢复后可能发送给 DeepSeek/);
  assert.equal(document.activeElement,button('取消'));
  assert.equal(shotCount(),0,'changed disclosure must be reviewed');
  const confirmButton=button('确认并截图');
  await settle(()=>{confirmButton.click(); confirmButton.click();});
  assert.equal(shotCount(),1,'double click commits once');
  assert.equal(actions.at(-1).screenshot_confirmation,queued);
  assert.match(document.querySelector('[role=status]').textContent,/等待队列恢复/);
  shotCheck=()=>prompt('local',false);
  await ask();
  assert.equal(shotCount(),2); assert.equal(actions.at(-1).screenshot_confirmation,undefined);
  assert.match(document.querySelector('[role=status]').textContent,/已保存在本机/);
  shotCheck=()=>prompt(cloud);
  await ask();
  await click(button('确认并截图'));
  assert.equal(shotCount(),3); assert.equal(actions.at(-1).screenshot_confirmation,cloud);
  assert.match(document.querySelector('[role=status]').textContent,/等待云端处理/);
  mode = 'floating';
  state={state:null,error:null,appearance:'sleeping',control:'resume',detail:null,notice:null};
  await dismiss();
  const rabbit = document.querySelector('.entry-rabbit');
  const marks = actions.filter(a => a.kind === 'mark').length;
  await settle(()=>rabbit.focus());
  await native(1,1);
  assert(!document.querySelector('.rabbit-menu'),'focus and pointer do not open');
  await click(rabbit);
  assert.equal(actions.filter(a=>a.kind==='mark').length,marks);
  assert.equal(document.querySelectorAll('.rabbit-menu>button').length,4);
  assert.equal(document.activeElement,rabbit,'keyboard activation retains focus');
  await escape();
  assert(!button('重点'),'Escape from the real active element dismisses');
  await click(rabbit);
  assert.equal(document.querySelector('.rabbit-menu').lastElementChild,button('重点'));
  await native(1,0);
  assert(button('重点'),'leaving does not close');
  await click(rabbit);
  assert(!button('重点'),'second click closes');
  await click(rabbit);
  await click(button('重点'));
  assert(!button('重点'));
  assert.equal(actions.filter(a=>a.kind==='mark').length,marks+1);
  await click(rabbit);
  await dismiss();
  await settle(() => emit('loppi-entry-native', { kind: 5, value: 1, geometry: { width: 68, height: 68, rabbit_x: 8, rabbit_y: 8, menu_y: 8, band: 0, top_band: 0, top_shift: 0 } }));
  assert(!document.querySelector('.rabbit-menu'), 'native drag collapses the menu');
  assert.equal(document.querySelector('.entry-floating').style.getPropertyValue('--entry-rabbit-y'), '8px', 'drag-start geometry keeps the rabbit visible even with feedback');
  await native(1, 1);
  assert(!document.querySelector('.rabbit-menu'), 'hover cannot reopen during drag');
  assert.equal(actions.filter(a => a.kind === 'mark').length, marks + 1, 'drag does not mark');
  assert.equal(drags.length, 0, 'pointer moves do not start asynchronous window dragging or write preferences');
  await settle(() => emit('loppi-entry-native', { kind: 5, value: 0, geometry: { width: 132, height: 296, rabbit_x: 8, rabbit_y: 8, menu_y: 68, band: 0, top_band: 0, top_shift: 0 } }));
  assert.equal(drags.length, 0, 'native completion saves position without a WebView round trip');
  assert.equal(document.querySelector('.entry-floating').dataset.menuDown, 'true');
  assert.equal(document.querySelector('.entry-floating').style.getPropertyValue('--entry-rabbit-y'), '8px');
  down=true;
  await native(10, 0);
  assert.equal(document.querySelector('.rabbit-menu').firstElementChild,button('重点'));
  await click(button('重点'));
  assert.equal(actions.filter(a => a.kind === 'mark').length, marks + 2, 'only explicit mark saves');
  await settle(() => emit('loppi-entry-native', { kind: 5, value: 0, error: 'position save failed' }));
  assert.match(document.querySelector('[role=status]').textContent, /position save failed/, 'position save errors remain visible');
  const platformDescriptor = Object.getOwnPropertyDescriptor(globalThis, 'navigator');
  Object.defineProperty(globalThis, 'navigator', { configurable: true, value: { platform: 'Win32' } });
  try {
    const windowsMarks = actions.filter(a => a.kind === 'mark').length;
    await settle(() => rabbit.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true, cancelable: true, button: 0 })));
    assert.equal(drags.length, 1, 'Windows WebView pointer starts the existing native move loop');
    await settle(() => rabbit.dispatchEvent(new MouseEvent('click', { bubbles: true, detail: 1 })));
    assert.equal(actions.filter(a => a.kind === 'mark').length, windowsMarks, 'physical click waits for native release ownership');
    await native(10, 1);
    assert.equal(actions.filter(a => a.kind === 'mark').length, windowsMarks, 'one native release opens without marking');
    await click(rabbit);
    assert.equal(actions.filter(a => a.kind === 'mark').length, windowsMarks, 'Windows keyboard activation closes without marking');
  } finally {
    if (platformDescriptor) Object.defineProperty(globalThis, 'navigator', platformDescriptor);
    else delete globalThis.navigator;
  }
  await activate();
  shotCheck=()=>prompt(cloud,false);
  await click(button('截图'));
  assert.equal(shotCount(),4,'already confirmed scope is shared with floating menu');
  assert.equal(document.querySelector('[role=dialog]'),null);
  await activate();
  shotCheck=()=>prompt(queued);
  await click(button('截图'));
  assert.equal(layouts.at(-1).view,'disclosure');
  assert.equal(document.activeElement,button('取消'));
  await escape();
  assert.equal(shotCount(),4);

  const onRefresh = async()=>{};
  function MainCapture({snapshot}) {
    const control=useCaptureControl({snapshot,onRefresh,onSettings:target=>targets.push(target)});
    return React.createElement(CaptureStatus,{snapshot,control});
  }
  const renderMain=snapshot=>settle(()=>root.render(React.createElement(MainCapture,{snapshot})));
  await renderMain(permissionFault);
  assert(document.querySelector('.capture-status-copy').textContent.includes(permission));
  assert(button('暂停记录') && button('检查电脑声音'));
  await renderMain(partial);
  const beforeMain=actions.length;
  for(const selector of ['.capture-status-rabbit','.capture-status-copy','.capture-status']) await click(document.querySelector(selector));
  await click(button('检查电脑声音'));
  assert.equal(targets.at(-1),'system');
  assert.equal(actions.length,beforeMain);
  const retry=button('重试电脑声音');
  await settle(()=>{retry.click();retry.click()});
  assert.deepEqual(coreRequests,[{type:'retry_audio_source',source:'system'}]);
  assert(button('电脑声音恢复中…').disabled,'acknowledgement is not recovery');
  assert.match(document.querySelector('.capture-status-copy').textContent,/仅麦克风记录中电脑声音暂不可用/);
  assert(!button('暂停记录').disabled);
  await renderMain({...partial,appearance:'listening',state:{...working,system_recording:true,system_phase:'recording'}});
  assert(!button('电脑声音恢复中…'));
  await renderMain(partial);
  let finishRetry;
  waitForRetry=new Promise(resolve=>{finishRetry=resolve});
  await click(button('重试电脑声音'));
  await click(button('暂停记录'));
  assert.equal(actions.at(-1).control,'pause');
  await renderMain(paused);
  await settle(()=>finishRetry({type:'ok'}));
  assert.equal(actions.length,beforeMain+1,'late recovery never sends a resume');
  assert.match(document.querySelector('.capture-status-copy').textContent,/已手动暂停下次自动开录/);
  assert.equal(button('查看计划'),undefined);
  assert.equal(document.querySelector('.capture-actions'),null);
  await renderMain({...paused,state:{...paused.state,recording_schedule:{enabled:false}}});
  assert.match(document.querySelector('.capture-status-copy').textContent,/定时录制已关闭/);
  assert.equal(document.querySelector('.capture-actions'),null);
  await renderMain({...paused,state:{...paused.state,recording_schedule:{enabled:true}}});
  assert(button('重新检查'));
  assert.equal(actions.length,beforeMain+1);
  await renderMain({...partial,state:{...working,microphone_recording:false,microphone_phase:'unavailable',system_recording:true,system_phase:'recording'}});
  assert.equal(button('重试电脑声音'),undefined);
  await click(button('检查麦克风'));
  assert.equal(targets.at(-1),'microphone');
  waitForRetry=undefined;
  await click(button('重试麦克风'));
  assert.deepEqual(coreRequests.at(-1),{type:'retry_audio_source',source:'microphone'});
  console.log('PASS: disclosure/cancel/queue/guard, independent capture controls, retry and plan, explicit activation, inert hover, session cancellation, idempotence, comment focus/cancel/failure/retry, floating click/drag');
} finally {
  await settle(() => root.unmount());
  clearMocks();
  dom.window.close();
}

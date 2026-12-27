// Real App. Synthetic IPC and a virtual foreground clock.
import assert from 'node:assert/strict';
import { registerHooks, createRequire } from 'node:module';
import { readFileSync, existsSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import ts from 'typescript';

const requireTest = createRequire(import.meta.url);
const { JSDOM } = requireTest('jsdom');
const dom = new JSDOM('<div id="root"></div>', { url: 'http://localhost/', pretendToBeVisual: true });
for (const name of ['window', 'document', 'Node', 'HTMLElement', 'HTMLTextAreaElement','HTMLButtonElement','HTMLInputElement','HTMLSelectElement', 'Event', 'MouseEvent', 'KeyboardEvent', 'MutationObserver']) globalThis[name] = dom.window[name];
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
const { DesktopLifecycle } = await import('../src/DesktopLifecycle.tsx');
const { emit } = await import('@tauri-apps/api/event');
window.HTMLDialogElement.prototype.showModal=function(){this.open=true;};
window.HTMLDialogElement.prototype.close=function(){this.open=false;};
globalThis.HTMLDialogElement=window.HTMLDialogElement;
const actions=[];
mockIPC((cmd,args)=>{
 if(cmd==='desktop_lifecycle')return {phase:'running',sequence:0,message:''};
 if(cmd==='lifecycle_action') actions.push(args.action);
}, {shouldMockEvents:true});
const root=createRoot(document.getElementById('root'));
const settle=async(fn)=>act(async()=>{await fn();await new Promise(resolve=>setTimeout(resolve,0));});
const text=()=>document.body.textContent;
const show=(phase,sequence,message='')=>settle(()=>emit('loppi-lifecycle',{phase,sequence,message}));
const click=caption=>settle(()=>Array.from(document.querySelectorAll('button')).find(b=>b.textContent===caption).click());
await settle(()=>root.render(React.createElement(DesktopLifecycle)));
try {
 assert.equal(text(),'');
 await show('disconnected',2,'离线');
 await show('running',1);
 assert.match(text(),/离线/);
 await click('重新连接');
 await show('running',3);
 assert.equal(text(),'');
 const samples=[];
 for(let i=0;i<20;i++){
  const sequence=4+5*i;
  const start=performance.now();
  await show('stopping',sequence);
  assert.match(text(),/正在退出/);
  assert.equal(document.querySelectorAll('button').length,0);
  const progress=performance.now();
  await show('unconfirmed',sequence+1,'尚未收到响应');
  assert.match(text(),/后台退出尚未确认/);
  const failure=performance.now();
  samples.push([progress-start,failure-progress]);
  await click('核查状态');
  await show('checking',sequence+2);
  assert.equal(document.querySelectorAll('button').length,0);
  await show('unconfirmed',sequence+3,'后台仍在运行');
  await click(i%2?'继续使用':'重试退出');
  await show('running',sequence+4);
  assert.equal(text(),'');
 }
 assert.equal(actions[0],'retry');
 for(let i=0;i<20;i++)assert.deepEqual(actions.slice(1+i*2,3+i*2),['check',i%2?'continue':'quit']);
 console.log('Synthetic event to DOM ms (not native paint):',JSON.stringify(samples));
} finally {
 await settle(()=>root.unmount());
 clearMocks();
}

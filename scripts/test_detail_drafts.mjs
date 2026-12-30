import assert from 'node:assert/strict';
import { test } from 'node:test';
import { registerHooks, createRequire } from 'node:module';
import { readFileSync, existsSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import ts from 'typescript';

const { JSDOM } = createRequire(import.meta.url)('jsdom');
const dom = new JSDOM('<div id="root"></div>', { url: 'http://localhost/', pretendToBeVisual: true });
for (const name of ['window', 'document', 'HTMLElement', 'HTMLButtonElement', 'HTMLInputElement', 'HTMLDialogElement', 'Event', 'MouseEvent', 'MutationObserver']) globalThis[name] = dom.window[name];
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
globalThis.ResizeObserver = class { observe() {} disconnect() {} };
globalThis.requestAnimationFrame = dom.window.requestAnimationFrame.bind(dom.window);
globalThis.cancelAnimationFrame = dom.window.cancelAnimationFrame.bind(dom.window);
window.isTauri = true;
globalThis.isTauri = true;
HTMLElement.prototype.scrollIntoView = function () {};
HTMLDialogElement.prototype.showModal = function () { this.open = true; };
HTMLDialogElement.prototype.close = function () { this.open = false; };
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
    if (/\.tsx?$/.test(url)) return {
      format: 'module', shortCircuit: true,
      source: ts.transpileModule(readFileSync(fileURLToPath(url), 'utf8'), { compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext, jsx: ts.JsxEmit.ReactJSX } }).outputText,
    };
    return next(url, context);
  },
});
const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { mockIPC, clearMocks } = await import('@tauri-apps/api/mocks');
const { default: App } = await import('../src/App.tsx');
import {makeDraftFixture} from './detail_drafts_fixture.mjs';
const {getDrafts, putDraft, forgetDraft, saveDraft, draftHidden, draftCleanupCount, verifyDrafts, trackDraftCleanup, invalidateCleanupReads} = await import('../src/detail-drafts.ts');
const {emit} = await import('@tauri-apps/api/event');
for(const name of ['KeyboardEvent','Node','Element','HTMLLabelElement','HTMLTextAreaElement','CompositionEvent'])globalThis[name]=window[name];
globalThis.IntersectionObserver=class{observe(){}disconnect(){}};
const settle = async (fn = () => {}) => act(async () => { await fn(); await new Promise(resolve => setTimeout(resolve, 0)); });
const all=selector=>[...document.querySelectorAll(selector)];
const one=selector=>document.querySelector(selector);
const button=label=>all('button').find(e=>e.textContent.trim()===label);
async function click(selector){
 const el=typeof selector==='string'?one(selector):selector;
 assert(el&&!el.disabled,'enabled button '+String(selector)+' in '+document.body.textContent.slice(-350));
 await settle(()=>el.click());
}
const type=(el,value)=>settle(()=>{
 Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype,'value').set.call(el,value);
 el.dispatchEvent(new Event('input',{bubbles:true}));
});
const escape=el=>settle(()=>el.dispatchEvent(new KeyboardEvent('keydown',{key:'Escape',bubbles:true,cancelable:true})));
const note=()=>one('.note-composer textarea');
const correction=()=>one('.inline-editor textarea');
const row=i=>all('.transcript-content .text-action')[i];

test('Session drafts across the timeline, detail, corrections, navigation, quit and cleanup',async(t)=>{
 const fixture=makeDraftFixture();
 let delayedImage,delayedSearch,delayedDetail;
 let pauseDetail=false;
 mockIPC((command,args)=>{
 if(command==='onboarding_status')return {completed:false};
 if(args?.request?.type==='screenshot_data')return new Promise(resolve=>{delayedImage=resolve;});
 if(args?.request?.type==='search')return new Promise(resolve=>{delayedSearch=resolve;});
 if(pauseDetail&&args?.request?.type==='event_detail')return new Promise(resolve=>{delayedDetail=()=>resolve(fixture.respond(command,args));});
 return fixture.respond(command,args);
 },{shouldMockEvents:true});
 const root=createRoot(one('#root'));
 try{
  await settle(()=>root.render(React.createElement(App)));
  await settle();
  await click('.setup-later');
  await click('.event-card');
  await t.test('No audio • selection has no playback, empty input releases the anchor, IME retains composition start',async()=>{
   assert.equal(one('.note-time').title,'定位到此刻');
   assert.match(one('.note-composer').textContent,/在 16:30:00 写笔记.*本段起点/);
   await type(note(),'   ');assert.equal(getDrafts().length,0);
   await settle(()=>note().dispatchEvent(new CompositionEvent('compositionstart',{bubbles:true})));
   await type(note(),'q');assert.equal(getDrafts().length,0);
   await click('.note-time');
   await type(note(),'确认');
   await settle(()=>note().dispatchEvent(new CompositionEvent('compositionend',{bubbles:true,data:'确认'})));
   assert.equal(getDrafts()[0].at,fixture.base);
   assert.match(one('.note-composer').textContent,/笔记时间已固定 16:30:00/);
   await click(button('改到 17:09:00'));
   assert.equal(getDrafts()[0].at,fixture.at);
   await click(button('撤销改时'));
   assert.equal(getDrafts()[0].at,fixture.base);
   await type(note(),'');assert.equal(getDrafts().length,0);
   assert.match(one('.note-composer').textContent,/在 17:09:00 写笔记/);
   await type(note(),'确认交付日期');
   await escape(note());
   assert(one('.draft-resume'));
   await click('.draft-resume');
   assert.equal(note().value,'确认交付日期');
  });
  await t.test('A/B cursors restore independently. Esc collapses. Discarding B preserves A.',async()=>{
   await click(row(0));assert.equal(getDrafts().length,1);
   await type(correction(),'改第一句');
   await settle(()=>{correction().focus();correction().setSelectionRange(1,2);document.dispatchEvent(new Event('selectionchange'));});
   await click(row(1));await type(correction(),'改第二句');
   assert.equal(getDrafts().length,3);
   await click(row(0));assert.equal(correction().value,'改第一句');
   assert.equal(correction().selectionStart,1);assert.equal(correction().selectionEnd,2);
   await escape(correction());assert(!correction());
   await click(row(1));assert.equal(correction().value,'改第二句');
   await click(one('.inline-editor button'));
   assert.equal(getDrafts().length,2);
  });
  await click('button[aria-label="关闭详情"]');
  await t.test('Card, list and quit show counts, no unsaved text. Return restores a draft.',async()=>{
   assert(one('.draft-mark'));assert.match(one('.draft-count').textContent,/草稿 2/);
   assert(!document.body.textContent.includes('改第一句'));
   await click(button('继续设置'));assert(one('.setup-later'));
   await settle(()=>emit('loppi-quit-request'));
   assert.equal(document.activeElement.textContent,'返回处理');
   assert.match(one('.app-dialog').textContent,/还有 2 份草稿/);
   await click(button('返回处理'));
   assert.equal(all('.draft-link').length,2);
   assert(!one('.app-dialog').textContent.includes('确认交付日期'));
   await click(all('.draft-link')[1]);
   assert.equal(note().value,'确认交付日期');
   assert.equal(correction().value,'改第一句');
  });
  await t.test('A conflicting revision requires re-confirmation against the current text.',async()=>{
   fixture.rows[0].revision=2;fixture.rows[0].text='别人校对后的版本';
   await click(button('保存'));
   assert.match(one('.draft-conflict').textContent,/别人校对后的版本/);
   assert.equal(correction().value,'改第一句');
   await click(button('确认使用草稿'));
   assert.equal(fixture.rows[0].text,'改第一句');assert.equal(getDrafts().length,1);
  });
  await t.test('Queue return restores the location and note without starting playback.',async()=>{
   await click('.detail-status-link');assert.equal(note(),null);
   await click('.draft-return');
   assert.equal(note().value,'确认交付日期');
   assert(!fixture.requests.some(r=>r.request.type==='playback_chunk'));
  });
  await t.test('An uncertain result retries one receipt and highlights one saved note.',async()=>{
   fixture.dropNext=true;
   await click(button('保存笔记'));
   assert(note().readOnly);
   assert.match(document.body.textContent,/正在核对保存结果/);
   await click(button('确认上次提交'));
   assert.equal(fixture.moments.length,2);
   const writes=fixture.requests.filter(r=>r.request.type==='add_moment');
   assert.equal(writes.length,2);assert.equal(writes[0].requestId,writes[1].requestId);
   assert.equal(writes[0].request.anchor_ms,fixture.at);
   assert.equal(getDrafts().length,0);
   assert(one('.just-saved'));
   assert.deepEqual(fixture.commands.filter(r=>r.command==='set_draft_guard').at(-1).args,{active:false});
  });
  await t.test('A queue return to a shortened event keeps the displaced draft and reads its new bounds once.',async()=>{
   await click('.note-time');await type(note(),'保留时刻');
   await click('.detail-status-link');
   const prev=fixture.event.ended_ms, before=fixture.requests.length;
   fixture.event.ended_ms=fixture.at-60000;
   await click('.draft-return');
   assert.match(one('.note-composer').textContent,/原时刻已移出本段/);
   assert(button('保存笔记').disabled);
   assert.equal(getDrafts()[0].at,fixture.at);
   assert.deepEqual(fixture.requests.slice(before).map(r=>r.request.type).filter(t=>t==='event_detail'||t==='detail_window'),['detail_window','event_detail']);
   fixture.event.ended_ms=prev;
   await click(button('放弃修改'));
   await click('button[aria-label="关闭详情"]');await click('.event-card');
  });
  await t.test('Moved bounds do not silently refile a note. Explicit reassignment preserves text.',async()=>{
   await click('.note-time');await type(note(),'保留时刻');
   await click('button[aria-label="关闭详情"]');
   fixture.event.ended_ms=fixture.at-60000;
   await click('.event-card');
   assert.match(one('.note-composer').textContent,/原时刻已移出本段/);
   assert(button('保存笔记').disabled);assert(button('回到原时刻'));
   await click(button('改用当前位置'));
   assert.equal(getDrafts()[0].at,fixture.base);assert.equal(note().value,'保留时刻');
   await click(button('撤销改时'));assert.equal(getDrafts()[0].at,fixture.at);
   await click(button('放弃修改'));assert.equal(getDrafts().length,0);
  });
  await t.test('Cross-midnight preview and end boundary use the exact last millisecond.',async()=>{
   await click('button[aria-label="关闭详情"]');
   const midnight=new Date(fixture.at).setHours(24,0,0,0);
   fixture.event.ended_ms=midnight+4000;fixture.event.has_audio=true;
   await click('.event-card');
   assert.match(one('.note-composer').textContent,/\d+\/\d+ 16:30:00/);
   const slider=one('.player-track');
   const start=Number(slider.value);
   await settle(()=>slider.dispatchEvent(new KeyboardEvent('keydown',{key:'ArrowRight',bubbles:true,cancelable:true})));
   assert.equal(Number(slider.value),start+1000);
   await type(note(),'同一秒内不显示相同的目标时间');
   await settle(()=>{
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(slider,String(start+1001));
    slider.dispatchEvent(new Event('input',{bubbles:true}));
   });
   assert(!one('.draft-time-links').textContent.includes('改到'));
   assert.equal(getDrafts()[0].at,start+1000);
   await click(button('放弃修改'));
   await settle(()=>{
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(slider,String(fixture.event.ended_ms));
    slider.dispatchEvent(new Event('input',{bubbles:true}));
   });
   assert.match(one('.note-composer').textContent,/\d+\/\d+ 00:00:03/);
   await type(note(),'跨日笔记');
   assert.equal(getDrafts()[0].at,fixture.event.ended_ms-1);
   await click(button('放弃修改'));
   await click('button[aria-label="关闭详情"]');
  });
  await t.test('Cleanup hides only affected notes and intersecting sentences. Quit cannot expose hidden content.',async()=>{
   const scope={from_ms:fixture.base+500,to_ms:fixture.base+2100,sources:'microphone'};
   const noteDraft={at:scope.from_ms,generation:1,key:'one',value:'范围内笔记',item:{...fixture.event,sources:'system'}};
   const outside={...noteDraft,at:scope.to_ms,key:'two',value:'边界笔记'};
   const segment={id:'test',revision:1,start:fixture.base,end:scope.from_ms+1,source:'microphone'};
   const sentence={...noteDraft,at:fixture.base,key:'three',sentence:segment,value:'相交修正'};
   const other={...sentence,key:'four',sentence:{...segment,source:'system'}};
   await settle(()=>{[noteDraft,outside,sentence,other].forEach(putDraft);});
   assert.equal(draftCleanupCount(scope),2);
   await settle(()=>trackDraftCleanup('test',scope,'pending'));
   assert.equal(draftHidden(noteDraft),true);assert.equal(draftHidden(sentence),true);
   assert.equal(draftHidden(outside),false);assert.equal(draftHidden(other),false);
   await settle(()=>trackDraftCleanup('test',scope,'unknown'));
   await settle(()=>emit('loppi-quit-request'));
   assert.match(one('.app-dialog').textContent,/还有 4 份草稿/);
   await click(button('返回处理'));
   assert.equal(all('.draft-status').length,2);assert.equal(all('.draft-link').length,2);
   assert(!one('.app-dialog').textContent.includes(noteDraft.value));
   await escape(one('.app-dialog'));
   await settle(()=>trackDraftCleanup('test',null,'rejected'));
   assert(!draftHidden(noteDraft));assert(!draftHidden(sentence));
   await settle(()=>trackDraftCleanup('test',scope,'complete'));
   assert.deepEqual(getDrafts(),[outside,other]);
   fixture.unavailable=true;await settle(verifyDrafts);
   assert(draftHidden(outside));assert(draftHidden(other));
   fixture.unavailable=false;fixture.generation=2;await settle(verifyDrafts);
   assert(!draftHidden(outside));assert(!draftHidden(other));
   fixture.ranges=[{...scope,sources:'system',generation:2}];fixture.generation=3;
   await settle(verifyDrafts);
   assert.deepEqual(getDrafts(),[outside]);
   await settle(()=>forgetDraft(outside));
  });
  await t.test('A late receipt cannot remove newer edits or resurrect a cleaned draft.',async()=>{
   const draft={at:fixture.base,generation:3,key:'one',value:'合成文字',item:fixture.event};
   const request={type:'add_moment',anchor_ms:fixture.base,text:draft.value,kind:'comment'};
   const newer={...draft,value:'修改后的合成文字'};
   await settle(async()=>{
    putDraft(draft);
    const old=saveDraft(draft,request);
    putDraft(newer);
    await old;
   });
   assert.deepEqual(getDrafts(),[newer]);
   const scope={from_ms:fixture.base,to_ms:fixture.at,sources:'system'};
   await settle(async()=>{
    fixture.dropNext=true;
    const active=saveDraft(newer,request);
    trackDraftCleanup('test',scope,'complete');
    await active;
   });
   assert.equal(getDrafts().length,0);
   assert(!JSON.stringify(window.localStorage).includes('合成文字'));
   assert(fixture.commands.filter(r=>r.command==='set_draft_guard').every(r=>Object.keys(r.args).join()==='active'));
  });
  await t.test('A late cleanup receipt never consumes new writing in an already cleared range.',async()=>{
   const scope={from_ms:fixture.base,to_ms:fixture.at,sources:'both'};
   const after={key:'same',at:fixture.base,generation:4,value:'清理后新写',item:fixture.event};
   await settle(()=>{
     trackDraftCleanup('late',scope,'pending');
     putDraft(after);
     trackDraftCleanup('late',scope,'unknown');
     assert(!draftHidden(after));
     trackDraftCleanup('late',null,'complete');
   });
   assert.deepEqual(getDrafts(),[after]);
   await settle(()=>forgetDraft(after));
  });
  await t.test('Clipped export needs canonical bounds. Deletion requires only the explicit ID and revision.',async()=>{
   pauseDetail=true;await click('.event-card');
   assert(!button('删除事件').disabled);assert(!button('清理数据'));assert(button('导出').disabled);
   pauseDetail=false;await settle(delayedDetail);
   assert(!button('删除事件').disabled);assert(!button('导出').disabled);
   await click('button[aria-label="关闭详情"]');
  });
  await t.test('Timeline search clears on click or Escape and ignores late replies.',async()=>{
   const input=one('.section-heading .transcript-search input');
   const enter=()=>settle(()=>{
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(input,'交付');
    input.dispatchEvent(new Event('input',{bubbles:true}));
   });
   await enter();
   await click('.transcript-search button[type=submit]');
   await click('button[aria-label="清空搜索"]');
   assert.equal(input.value,'');
   assert.equal(document.activeElement,input);
   await settle(()=>delayedSearch({type:'search',hits:[]}));
   assert.equal(one('.transcript-results'),null);
   await enter();
   await escape(input);
   assert.equal(input.value,'');
   assert.equal(one('button[aria-label="清空搜索"]'),null);
  });
  await t.test('Next-day cleanup evicts a whole cross-midnight search hit and its late reply.',async()=>{
   const input=one('.transcript-search input');
   await settle(()=>{
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(input,'跨日');
    input.dispatchEvent(new Event('input',{bubbles:true}));
   });
   const end=new Date().setHours(24,0,0,0);
   const reply={type:'search',hits:[{item_id:'midnight',source:'microphone',started_ms:end-1000,ended_ms:end+3000,text:'跨日整句'}]};
   const clear=()=>invalidateCleanupReads([{from_ms:end,to_ms:end+2000,sources:'microphone'}]);
   await click('.transcript-search button');
   await settle(()=>delayedSearch(reply));assert(document.body.textContent.includes('跨日整句'));
   await settle(clear);assert(!document.body.textContent.includes('跨日整句'));
   await click('.transcript-search button');await settle(clear);
   await settle(()=>delayedSearch(reply));assert(!document.body.textContent.includes('跨日整句'));
  });
  await t.test('External cleanup invalidates stale images and search reads during unrelated editing.',async()=>{
   const input=one('.transcript-search input');
   await settle(()=>{
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(input,'确认');
    input.dispatchEvent(new Event('input',{bubbles:true}));
   });
   await click('.transcript-search button');
   fixture.moments.push({kind:'screenshot',id:'img',anchor_ms:fixture.at,created_ms:fixture.at});
   await click('.event-card');await click(row(0));await type(correction(),'保留修改 A');
   await click('.screenshot-card');
   const previous=fixture.rows[1].text;
   fixture.rows.splice(1,1);fixture.moments.length=0;
   fixture.ranges=[{from_ms:fixture.at,to_ms:fixture.at+5000,generation:3,sources:'both'}];fixture.generation=4;
   await settle(verifyDrafts);await settle();
   await settle(()=>{delayedImage({type:'screenshot_data',png_base64:'abc'});delayedSearch({type:'search',hits:[{item_id:'stale',started_ms:fixture.at,text:'已清除的搜索结果'}]});});
   assert.equal(correction()?.value,'保留修改 A');
   assert(!document.body.textContent.includes(previous));assert(!one('.screenshot-card'));
   assert(!one('img[src^="data:image/png;base64,abc"]'));assert(!document.body.textContent.includes('已清除的搜索结果'));
   await click('.detail-status-link');assert(one('.draft-return'));
   fixture.generation=5;fixture.ranges=[];await settle(verifyDrafts);assert(one('.draft-return'),'raw audio rotation preserves return');
   await click('.draft-return');
   const editor=correction();assert(editor);
   fixture.ranges=[{from_ms:fixture.base-5000,to_ms:fixture.base,generation:5,sources:'both'}];fixture.generation=6;
   await settle(verifyDrafts);assert.equal(correction(),editor,'adjacent cleanup keeps editor mounted');
   await click('.detail-status-link');assert(one('.draft-return'));
   fixture.ranges=[{from_ms:fixture.at,to_ms:fixture.at+8000,generation:6,sources:'both'}];fixture.generation=7;await settle(verifyDrafts);assert(!one('.draft-return'));
  });
 } finally {
  await settle(()=>root.unmount());clearMocks();dom.window.close();
 }
});

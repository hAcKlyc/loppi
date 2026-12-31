// Real DetailDrawer/React with mocked Core reads and IntersectionObserver delivery.
import assert from 'node:assert/strict';
import { registerHooks } from 'node:module';
import { readFileSync, existsSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import ts from 'typescript';
import { JSDOM } from 'jsdom';

const dom = new JSDOM('<div id="root"></div>', { url: 'http://localhost/', pretendToBeVisual: true });
for (const name of ['window', 'document', 'HTMLElement', 'HTMLDialogElement', 'HTMLButtonElement', 'HTMLTextAreaElement', 'Event', 'MouseEvent', 'KeyboardEvent']) globalThis[name] = dom.window[name];
HTMLDialogElement.prototype.showModal = function () { this.setAttribute('open', ''); };
HTMLDialogElement.prototype.close = function () { this.removeAttribute('open'); };
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
globalThis.isTauri = true;
const observers = new Set();
globalThis.IntersectionObserver = class {
  constructor(callback, options) { this.callback = callback; this.options = options; }
  observe(target) { this.target = target; observers.add(this); }
  disconnect() { observers.delete(this); }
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
    if (/\.tsx?$/.test(url)) return { format: 'module', shortCircuit: true, source: ts.transpileModule(readFileSync(fileURLToPath(url), 'utf8'), {
      compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext, jsx: ts.JsxEmit.ReactJSX },
    }).outputText };
    return next(url, context);
  },
});
const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { mockIPC, clearMocks } = await import('@tauri-apps/api/mocks');
const { DetailDrawer } = await import('../src/DetailDrawer.tsx');
const pageSize = 30;
const from = 1_000_000;
const row = (prefix, index, width) => ({ id: `${prefix}-${index}`, source: 'microphone', started_ms: from + index * width, ended_ms: from + (index + 1) * width, text: `${prefix} ${index}` });
let coarse = Array.from({ length: 120 }, (_, i) => row('coarse', i, 20_000));
let precise = Array.from({ length: 465 }, (_, i) => ({ ...row('precise', i, 5_000), revision: 0 }));
const base = { id: 'fixture', title: '分页回归', started_ms: from, ended_ms: from + 2_400_000, sources: 'microphone', processing_state: 'partial_transcript', coarse_segments: [], precise_segments: [] };
let hit, replaced = false, moments = [], expectedAt, restore, returnPoint;
const seekHits = [], correctionWrites = [], playback = [];
let preciseOnlyWindow = false;
let noteReads = 0;
let version = 0, key = 0, initialAt, failOffset = null, holdOffset = null, hold, release, calls = [], cleanupGeneration;
mockIPC(async (command, { request }) => {
  if (command === 'set_draft_guard') return null;
  if (request.type === 'playback_chunk') playback.push(request);
  if (request.type === 'moments') noteReads++;
  if (request.type === 'range_detail') throw Error('simulated range detail failure');
  if (request.type === 'correct_text') {
    correctionWrites.push(request);
    throw Error('unexpected write during correction navigation');
  }
  if (request.type === 'detail_window') {
    seekHits.push(request.query.hit?.item_id);
    const {at_ms, hit, cursor, limit, scope} = request.query;
    assert.equal(scope.event_id, base.id);
    assert.equal(limit, pageSize);
    assert.equal(at_ms, expectedAt ?? initialAt);
    calls.push(cursor?.before ? 'before' : 'seek');
    const match = hit ? precise.find(s=>s.id===hit.item_id) : precise.find(s=>s.started_ms<=at_ms&&s.ended_ms>at_ms);
    const missing = replaced || (hit?.kind==='precise' && !match);
    const next = precise.findIndex(s=>s.started_ms>=at_ms);
    const center = match ? precise.indexOf(match) : next<0 ? precise.length - 1 : next;
    const end = cursor?.before ? cursor.edge : Math.min(precise.length, center + 15);
    const start = cursor?.before ? Math.max(0, end-limit) : Math.max(0,center-15);
    const reply = {type:'event', cleanup_generation:cleanupGeneration??0, snapshot_version:'core:'+version,
      event:{...base,coarse_segments:preciseOnlyWindow ? [] : coarse,precise_segments:precise.slice(start,end)},
      window:{target: missing?'replaced':'matched',matched_id:missing?null:match?.id,
        before:start?{before:true,edge:start}:null,after:end===precise.length?null:{before:false,edge:end},hidden_coarse:[]}};
    if (holdOffset === 'seek') await hold;
    return reply;
  }
  if (request.type === 'event_detail') {
    assert.equal(request.limit, pageSize, 'preserve bounded IPC pages');
    calls.push(request.offset);
    if (request.offset === holdOffset) await hold;
    if (request.offset === failOffset) throw Error('simulated page failure');
    return { type: 'event', cleanup_generation: cleanupGeneration, event: { ...base, coarse_segments: coarse.slice(request.offset, request.offset + request.limit), precise_segments: precise.slice(request.offset, request.offset + request.limit) } };
  }
  if (request.type === 'session_speakers') return { type: 'session_speakers', speakers: [] };
  if (request.type === 'moments') return { type: 'moments', moments };
  if (request.type === 'draft_clears') {
    return {type:'draft_clears',generation:Math.max(cleanupGeneration??0,request.generation),ranges:[]};
  }
  throw Error(`unexpected request ${request.type}`);
});
const root = createRoot(document.getElementById('root'));
const settle = async (fn = () => {}) => act(async () => { await fn(); await new Promise(r => setTimeout(r, 0)); });
const render = () => root.render(React.createElement(DetailDrawer, { key, item: base, initialAt, hit, restore, people: [], refreshToken: version,
  onClose: () => root.render(null), onEdit() {}, onTools() {}, onQueue() {}, onLeave(point) { returnPoint = point; },
  onDataAction(kind) { assert.equal(kind,'export'); root.render(null); }, onChanged() {}, onMessage() {} }));
const q = selector => document.querySelector(selector);
const rows = () => [...document.querySelectorAll('.transcript-row')];
const button = text => [...document.querySelectorAll('button')].find(b => b.textContent === text);
const intersect = async (times = 1) => settle(() => {
  assert.equal(observers.size, 1, 'exactly one active transcript observer');
  const observer = [...observers][0];
  assert.equal(observer.options.root, q('.transcript-list'));
  for (let i = 0; i < times; i++) observer.callback([{ isIntersecting: true, target: observer.target }]);
});
const block = offset => { holdOffset = offset; hold = new Promise(r => { release = r; }); };
const unblock = async () => settle(() => { holdOffset = null; release(); });

try {
  await settle(render);
  assert.deepEqual(calls, [0]);
  assert(rows().length > 0 && rows().every(r => !r.textContent.includes('粗转')), 'first page must not invent a coarse suffix');
  assert(!button('显示更多文字'));
  const list = q('.transcript-list'); list.scrollTop = 123;
  block(pageSize);
  await intersect(4);
  assert.deepEqual(calls, [0, pageSize], 'repeated intersections start only one batch');
  assert.match(q('.transcript-pagination').textContent, /正在加载/);
  assert(rows().length > 0, 'in-flight pagination keeps existing text');
  await unblock();
  assert.equal(list.scrollTop, 123, 'pagination preserves reading position');
  assert(rows().some(r => r.textContent.includes('precise 45')));
  assert(rows().every(r => !r.textContent.includes('粗转')));

  failOffset = 2 * pageSize;
  const previousText = rows().map(r => r.textContent);
  await intersect();
  assert(q('.transcript-pagination .detail-load-error'));
  assert.deepEqual(rows().map(r => r.textContent), previousText);
  assert.equal(observers.size, 0, 'a failed page does not enter an automatic retry loop');
  const failedCount = calls.length;
  await settle(); assert.equal(calls.length, failedCount);
  failOffset = null;
  await settle(() => q('.transcript-pagination .detail-load-error button').click());
  assert(rows().some(r => r.textContent.includes('precise 75')), 'retry requests the failed next page');
  await settle(() => button('音频信息').click());
  assert.equal(observers.size, 0, 'hidden transcript never pages');
  await settle(() => button('文本转录').click());
  assert.equal(observers.size, 1);
  await settle(() => button('查看本地粗转').click());
  assert(rows().every(r => r.textContent.includes('粗转')));
  await settle(() => button('返回精转').click());
  while (q('.transcript-pagination')) await intersect();
  assert(!q('.transcript-pagination'), 'the final short page stops loading');
  assert.equal(rows().filter(r => r.textContent.includes('precise ')).length, 465);
  assert(rows().some(r => r.textContent.includes('粗转')), 'the genuine uncovered tail remains coarse');
  version++; list.scrollTop = 321; await settle(render);
  assert.equal(list.scrollTop, 321, 'background refresh preserves position');

  // Full pages need the final empty response to establish EOF, including ties.
  coarse = []; precise = precise.slice(0, pageSize); key++; calls = [];
  await settle(render); await intersect();
  assert.equal(rows().length, pageSize); assert(!q('.transcript-pagination'));

  // Clearing an earlier sentence shifts later OFFSETs. Rebuild the visible
  // prefix and the requested page together in the same scrolling element.
  precise = Array.from({ length: 100 }, (_, i) => ({ ...row('precise', i, 5_000), revision: 0 }));
  cleanupGeneration = 1; key++; calls = [];
  await settle(render);
  const beforeClear = rows().map(r => r.textContent);
  const clearedList = q('.transcript-list'); clearedList.scrollTop = 123;
  precise.shift(); cleanupGeneration++;
  block(0); await intersect();
  assert.deepEqual(calls, [0, pageSize, 0]);
  assert.equal(clearedList.style.visibility, 'hidden', 'deleted text is concealed as soon as the new generation is known');
  assert.equal(clearedList.getAttribute('aria-hidden'), 'true');
  assert.deepEqual(rows().map(r => r.textContent), beforeClear, 'old row layout preserves the scroll position until replay completes');
  await unblock();
  assert.equal(q('.transcript-list'), clearedList);
  assert.equal(clearedList.style.visibility, '');
  assert.equal(clearedList.scrollTop, 123);
  assert.equal(rows().length, 2 * pageSize - 1);
  assert.deepEqual(rows().map(r => r.textContent.match(/precise \d+/)?.[0]), precise.slice(0, rows().length).map(r => r.text));
  cleanupGeneration = undefined;

  // Opening at a time held behind an unresolved coarse sentence must fetch it.
  coarse = [row('coarse', 0, 1_000_000)];
  precise = Array.from({ length: 250 }, (_, i) => ({ ...row('precise', i, 5_000), revision: 0, ended_ms: from + i * 5_000 + 1_000 }));
  initialAt = from + 400_000; key++; calls = [];
  await settle(render);
  assert.deepEqual(calls,['seek'], 'seek directly with a crossing coarse sentence');
  assert.equal(q('.transcript-row.is-current').dataset.segment, 'precise-80');

  base.ended_ms = from + 10800000;
  coarse = [];
  precise = Array.from({length:1800},(_,i)=>({...row('precise',i,6000),revision:1}));
  initialAt=base.ended_ms-5000;
  precise[1798]={...precise[1798],started_ms:precise[1799].started_ms,ended_ms:base.ended_ms,source:'system'};
  hit={kind:'precise',source:'microphone',item_id:precise[1799].id,started_ms:precise[1799].started_ms,ended_ms:base.ended_ms};
  key++; calls=[];block('seek');await settle(render);
  for(let i=0;i<3;i++){version++;await settle(render);}
  assert.deepEqual(calls,['seek'], 'three foreground refreshes do not preempt the in-flight seek');
  await unblock();
  assert.deepEqual(calls,['seek','seek'],'at most one coalesced refresh');
  assert.equal(document.querySelectorAll('.transcript-row.is-current').length,1);
  assert.equal(q('.transcript-row.is-current').dataset.segment,'precise-1799');
  assert(rows().length<=30 && !q('.transcript-pagination [role=status]'));
  await settle(()=>button('加载更早的文字').click());
  assert.equal(calls.at(-1),'before');
  assert.equal(new Set(rows().map(r=>r.dataset.segment)).size,rows().length);
  assert(rows().some(r=>r.dataset.segment==='precise-1770'));
  precise.pop();replaced=true;version++;await settle(render);
  assert(!q('.transcript-row.is-current'),'removed hit cannot highlight simultaneous other source');
  assert.match(document.body.textContent,/原记录已更新或移除/);

  key++;calls=[];replaced=false;hit=undefined;initialAt=from+12000;
  block('seek');await settle(render);
  key++;initialAt=from+18000;holdOffset=null;await settle(render);
  await unblock();
  assert.equal(q('.transcript-row.is-current').dataset.segment,'precise-3','old target cannot overwrite current text');
  base.ended_ms=from+2400000;
  precise = Array.from({ length: 250 }, (_, i) => ({ ...row('precise', i, 5_000), revision: 0 }));

  // A note in a later page seeks the actual row without replaying the prefix.
  key++;calls=[];initialAt=undefined;base.has_audio=false;
  expectedAt=precise[244].started_ms;
  moments=[{id:'late-note',kind:'comment',text:'尾页笔记',anchor_ms:expectedAt,created_ms:expectedAt}];
  await settle(render);
  const transcript=q('.transcript-list');
  const rect=HTMLElement.prototype.getBoundingClientRect;
  HTMLElement.prototype.getBoundingClientRect=function(){
    if(!this.matches('.transcript-row'))return rect.call(this);
    const top=rows().indexOf(this)*30-transcript.scrollTop;
    return {top,bottom:top+30};
  };
  block('seek');await settle(()=>q('.note-time').click());
  assert.deepEqual(calls,[0,'seek']);
  assert(!q('[data-segment="precise-244"]'));
  await unblock();
  const targetRow=q('.transcript-row.is-current');
  assert.equal(targetRow.dataset.segment,'precise-244');
  assert.equal(targetRow.getBoundingClientRect().top,0,'wait for the target page instead of scrolling an unrelated old row');
  HTMLElement.prototype.getBoundingClientRect=rect;
  assert(rows().length<=pageSize);
  assert.deepEqual(calls,[0,'seek']);

  // A queue return restores the reading position separately from the playhead.
  key++;calls=[];initialAt=from;moments=[];
  restore={item:base,at:initialAt,tab:'transcript',readAt:expectedAt,scrollTop:0,notesTop:0,
    playbackSource:'microphone',transcriptSource:'best',editing:null,
    readHit:{kind:'precise',source:'microphone',item_id:precise[244].id,started_ms:expectedAt,ended_ms:precise[244].ended_ms}};
  await settle(render);
  assert.deepEqual(calls,['seek']);
  assert(q('[data-segment="precise-244"]'));
  assert.match(q('.audio-missing').textContent,/暂无可回听的原声/);
  restore=undefined;expectedAt=undefined;delete base.has_audio;

  // Returning from an export preview must not confuse an off-window draft
  // with a replaced sentence. Capture the real leave point, not a saved editor.
  key++; calls=[]; initialAt=undefined; cleanupGeneration=2;
  await settle(render); await intersect();
  const sentence = precise[1], readingRow = precise[49];
  const draftText = '第 2 句的用户修正', noteText = '同时保留起点笔记';
  const typeText = (field,value) => settle(() => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype,'value').set.call(field,value);
    field.dispatchEvent(new Event('input',{bubbles:true}));
  });
  await typeText(q('.note-composer textarea'),noteText);
  const noteAnchor=q('.note-composer-footer span').textContent;
  assert.match(noteAnchor,/笔记时间已固定/);
  const editor = () => q('[data-segment="precise-1"] .inline-editor textarea');
  await settle(() => q('[data-segment="precise-1"] .text-action').click());
  await typeText(editor(),draftText);
  const leavingList=q('.transcript-list');
  leavingList.scrollTop=49*30;
  for(const [index,el] of rows().entries()){
    const top=index*30-leavingList.scrollTop;
    el.getBoundingClientRect=()=>({top,bottom:top+30});
  }
  await settle(()=>q('.detail-menu summary').click());
  await settle(()=>button('导出').click());
  assert(!q('.detail-drawer'));
  assert.equal(returnPoint.editing,sentence.id);
  assert.equal(returnPoint.readHit.item_id,readingRow.id);
  async function resumeCorrection(){
    key++; calls=[]; restore=returnPoint; initialAt=restore.at; expectedAt=readingRow.started_ms;
    await settle(render);
    assert.deepEqual(calls,['seek'],'restore just the visible page');
    assert(q('[data-segment="precise-49"]')&&!q('[data-segment="precise-1"]'));
    assert(!document.body.textContent.includes('原句已变化'),'the reading window cannot prove a correction was replaced');
    assert(!button('加载更早的文字').disabled,'a distant correction cannot lock paging');
    const locate=button('定位到修正句');
    assert(locate&&!locate.disabled,'an off-window edit remains reachable');
    expectedAt=sentence.started_ms;
    await settle(()=>locate.click());
    assert.equal(seekHits.at(-1),sentence.id,'seek by sentence identity, even when speakers overlap');
    assert.deepEqual(calls,['seek','seek'],'jump directly to the draft without replaying earlier pages');
    assert.equal(q('.note-composer textarea').value,noteText);
    assert.equal(q('.note-composer-footer span').textContent,noteAnchor);
    assert.equal(playback.length,0,'return and correction location never start playback');
    assert.equal(correctionWrites.length,0);
  }
  await resumeCorrection();
  assert.equal(editor()?.value,draftText);
  assert(!q('.draft-conflict'));
  assert(!editor().readOnly && !button('保存').disabled);
  precise[1]={...sentence,revision:sentence.revision+1,text:'另一位用户已修正原句'};
  version++;
  await resumeCorrection();
  assert.equal(editor()?.value,draftText);
  assert.match(q('.draft-conflict').textContent,/另一位用户已修正原句/);
  assert(button('确认使用草稿')&&!button('保存'),'a real revision conflict still requires explicit confirmation');
  // An exact lookup now returns replaced. A new sentence at the same
  // timestamp must never inherit the old correction or a save action.
  precise[1]={...sentence,id:'replacement',text:'同一时刻的另一句'};
  version++;
  await resumeCorrection();
  assert(q('[data-segment="replacement"]'));
  assert.match(q('.draft-status').textContent,/原句已变化/);
  const copy=q('textarea[aria-label="原句已变化的修正草稿"]');
  assert(copy?.readOnly && copy.value===draftText);
  assert(!q('.inline-editor')&&!button('定位到修正句'));
  await settle(()=>button('放弃修改').click());
  await settle(()=>q('.note-composer .draft-time-links button:last-child').click());
  assert.equal(correctionWrites.length,0);
  precise[1]=sentence; restore=undefined; expectedAt=undefined; cleanupGeneration=undefined;

  // Refresh supersedes pagination; the old result cannot overwrite newer pages.
  initialAt = undefined; coarse = []; key++; calls = [];
  await settle(render); block(pageSize); await intersect();
  version++; await settle(render); await unblock();
  assert(!rows().some(r => r.textContent.includes('precise 45')));
  assert.equal(observers.size, 1, 'the newest load releases the paging lock');

  block(pageSize); await intersect();
  await settle(() => root.render(null));
  const atClose = calls.length; await unblock();
  assert(!q('.detail-drawer')); assert.equal(observers.size, 0);
  assert.equal(calls.length, atClose, 'closed detail does not request further pages');
  // A note can jump from coarse mode to a window containing only precise text.
  key++; calls=[]; preciseOnlyWindow=true; initialAt=undefined; hit=undefined;
  coarse=Array.from({length:30},(_,i)=>row('coarse',i,5000));
  expectedAt=precise.at(-1).started_ms;
  moments=[{id:'late',kind:'comment',text:'尾页笔记',anchor_ms:expectedAt,created_ms:expectedAt}];
  await settle(render);
  await settle(()=>button('查看本地粗转').click());
  await settle(()=>q('.note-time').click());
  assert.deepEqual(calls,[0,'seek']);
  assert(q('[data-segment="'+precise.at(-1).id+'"]'));
  assert.doesNotMatch(document.body.textContent,/还没有转录文字/);

  // An independent note read can use fixed bounds despite a failed range read.
  key++; noteReads=0; delete base.id;
  moments=[{id:'existing',kind:'comment',text:'已有笔记',anchor_ms:from,created_ms:from},
    {id:'shot',kind:'screenshot',anchor_ms:from+1,created_ms:from+1,image_state:'complete',
      image_summary:'截图摘要',image_transcript:'　 ',ocr_text:'本机识别的原文',ocr_state:'complete'}];
  await settle(render); await settle();
  assert.equal(noteReads,1);
  assert.match(document.body.textContent,/已有笔记/);
  assert.match(document.body.textContent,/本机识别的原文/);
  assert.doesNotMatch(document.body.textContent,/图片中没有可转录的文字/);

  key++; base.id='fixture'; noteReads=0; failOffset=0;
  await settle(render);
  assert.equal(noteReads,0,'a failed named read still needs current bounds');
  console.log('PASS: precise/coarse boundary, scroll paging, concurrent cleanup, errors/retry, EOF, views, seek, correction return and replacement, refresh and close');
} finally {
  await settle(() => root.unmount()); clearMocks(); dom.window.close();
}

// Exercise the real timeline, drawer and Tauri bridge with a synthetic Core.
import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';
import { registerHooks } from 'node:module';
import { JSDOM } from 'jsdom';
import ts from 'typescript';

const dom = new JSDOM('<div id="root"></div>', { url: 'http://localhost/', pretendToBeVisual: true });
for (const key of ['window', 'document', 'HTMLElement', 'HTMLDialogElement', 'HTMLButtonElement', 'HTMLInputElement',
  'HTMLTextAreaElement', 'Event', 'MouseEvent', 'KeyboardEvent', 'MutationObserver']) globalThis[key] = dom.window[key];
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
globalThis.ResizeObserver = class { observe() {} disconnect() {} };
globalThis.requestAnimationFrame = window.requestAnimationFrame.bind(window);
globalThis.cancelAnimationFrame = window.cancelAnimationFrame.bind(window);
globalThis.isTauri = window.isTauri = true;
HTMLElement.prototype.scrollIntoView = function () {};
HTMLDialogElement.prototype.showModal = function () { this.open = true; };
HTMLDialogElement.prototype.close = function () { this.open = false; };
const NativeDate = Date;
let clock = new Date(2026, 10, 12, 14).getTime();
globalThis.Date = window.Date = class extends NativeDate {
  constructor(...args) { super(...(args.length ? args : [clock])); }
  static now() { return clock; }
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
    if (/\.(css|png|svg)$/.test(url)) return { format: 'module', source: 'export default "asset"', shortCircuit: true };
    if (/\.tsx?$/.test(url)) return { format: 'module', shortCircuit: true,
      source: ts.transpileModule(readFileSync(new URL(url), 'utf8'), { compilerOptions: {
        target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext, jsx: ts.JsxEmit.ReactJSX,
      } }).outputText };
    return next(url, context);
  },
});
const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { mockIPC, clearMocks } = await import('@tauri-apps/api/mocks');
const { default: App } = await import('../src/App.tsx');
const { getDrafts } = await import('../src/detail-drafts.ts');
const { dayBounds } = await import('../src/api.ts');

const [today] = dayBounds(new Date());
const [yesterday] = dayBounds(new Date(today - 1));
const state = { revision: 1, enabled_intent: true, paused_intent: true, storage_paused: false, microphone_enabled: true,
  system_enabled: true, capture_state: 'paused', microphone_phase: 'idle', system_phase: 'idle',
  microphone_recording: false, system_recording: false };
function event(id, title, start, sources = 'microphone') {
  return { id, title, revision: 7, started_ms: start, ended_ms: start + 5000, sources, summary: title + '摘要',
    manual_range_id: null, processing_state: 'transcribed', recording_sources: [], coarse_segments: [], precise_segments: [] };
}
const target = event('target', '目标事件', today + 10000);
const parallel = event('parallel', '同时段电脑声音', target.started_ms, 'system');
const adjacent = event('adjacent', '相邻事件', target.ended_ms);
const previous = event('previous', '前一天事件', yesterday + 5000);
const records = new Map([target, parallel, adjacent, previous].map(row => [row.id, row]));
const writes = [], requests = [], cleanup = [];
let delayedTimeline, delayedCheck;
const failure = (code, message) => ({ type: 'error', code, message });
mockIPC((command, args) => {
  if (command === 'onboarding_status') return { completed: true };
  if (command === 'entry_snapshot') return { sequence: 1, state, error: null, mode: 'top', appearance: 'sleeping', control: 'resume' };
  if (command === 'cleanup_request') cleanup.push(command);
  if (command !== 'core_request') return null;
  const r = args.request;
  requests.push(r);
  if (r.type.includes('cleanup')) cleanup.push(r.type);
  if (r.type === 'delete_event') {
    const gate = Promise.withResolvers();
    writes.push({ ...gate, request: r, id: args.requestId });
    return gate.promise;
  }
  if (r.type === 'timeline') {
    const items = [...records.values()].filter(row => row.started_ms >= r.from_ms && row.started_ms < r.to_ms);
    const response = { type: 'timeline', items, gaps: [], materials: [] };
    if (delayedTimeline) {
      const gate = delayedTimeline;
      delayedTimeline = null;
      return gate.promise.then(() => response);
    }
    return response;
  }
  if (r.type === 'draft_clears') return { type: r.type, generation: 0, ranges: [] };
  if (r.type === 'search') {
    const { id, manual_range_id, started_ms, ended_ms, sources } = target;
    return { type: 'search', hits: [{ kind: 'coarse', item_id: 'transcript', source: sources, text: '检索原文',
      started_ms, ended_ms, owner: { id, manual_range_id, started_ms, ended_ms, sources } }] };
  }
  if (r.type === 'detail_window' || r.type === 'range_detail') {
    const { scope, hit } = r.query ?? { scope: r };
    const event = scope.kind === 'event' ? records.get(scope.event_id) : {
      ...target, id: null, title: null, summary: null, revision: null, ...scope,
      coarse_segments: [{ id: 'transcript', source: scope.sources, text: '检索原文',
        started_ms: scope.started_ms, ended_ms: scope.ended_ms }],
    };
    return { type: 'event', cleanup_generation: 0, snapshot_version: 'fixture', event,
      window: { target: 'matched', matched_id: hit?.item_id ?? 'transcript', before: null, after: null, hidden_coarse: [] } };
  }
  if (r.type === 'event_detail') {
    if (r.limit === 1 && delayedCheck) return delayedCheck.promise;
    const item = records.get(r.event_id);
    return item ? { type: 'event', event: item } : failure('event_not_found', 'event not found');
  }
  if (r.type === 'calendar_days') return { type: r.type, days: [yesterday, today] };
  if (r.type === 'calendar_adjacent') return { type: r.type,
    older_ms: r.from_ms === today ? yesterday : null, newer_ms: r.from_ms === yesterday ? today : null };
  if (r.type === 'moments') return { type: r.type, moments: [] };
  if (r.type === 'cloud_status') return { type: r.type, queues: [] };
  if (r.type === 'people') return { type: r.type, people: [] };
  if (r.type === 'models') return { type: r.type, state: { phase: 'ready', speaker_phase: 'ready', progress_percent: 100 } };
  return { type: r.type, state, items: [], tasks: [] };
}, { shouldMockEvents: true });
const root = createRoot(document.getElementById('root'));
const settle = async (fn = () => {}) => act(async () => { await fn(); await new Promise(resolve => setTimeout(resolve, 0)); });
const q = selector => document.querySelector(selector);
const all = selector => [...document.querySelectorAll(selector)];
const card = item => all('.event-card').find(el => el.querySelector('h3').textContent === item.title);
const button = label => all('.detail-menu button').find(el => el.textContent === label);
const click = async el => { assert(el && !el.disabled, 'expected enabled control'); await settle(() => el.click()); };
const focus = async () => { clock += 500; await settle(() => window.dispatchEvent(new Event('focus'))); };
const count = n => {
  assert.equal(q('.record-count')?.textContent, String(n));
  assert.equal(all('.event-card').length, n);
};
async function remove(item, repeat = false) {
  await click(q('.detail-menu summary'));
  const n = writes.length;
  const submit = button('删除事件');
  assert(submit && !submit.disabled);
  await settle(() => {
    submit.click();
    if (repeat) submit.click();
  });
  assert.equal(writes.length, n + 1, 'one direct write per menu action');
  assert(!q('dialog[open]'), 'no intermediate dialog');
  assert.deepEqual(writes[n].request, { type: 'delete_event', event_id: item.id, expected_revision: item.revision });
  assert(!q('.detail-drawer') && !card(item), 'hide target and close drawer without waiting for Core');
  return writes[n];
}
function assertOriginalText(start, item) {
  const reads = requests.slice(start).filter(r => ['detail_window', 'range_detail', 'event_detail'].includes(r.type));
  assert(reads.length, 'original text was requested');
  for (const r of reads) {
    const scope = r.query?.scope ?? r;
    assert.equal(scope.kind ?? scope.type, r.type === 'range_detail' ? 'range_detail' : 'range');
    assert(!scope.event_id);
    assert.equal(scope.sources, item.sources);
    assert.equal(scope.started_ms, item.started_ms);
    assert.equal(scope.ended_ms, item.ended_ms);
  }
  assert(q('.detail-drawer')?.textContent.includes('检索原文'));
  assert(!q('.detail-title-trigger') && !button('删除事件'));
}
const checks = () => requests.filter(r => r.type === 'event_detail' && r.limit === 1);
const confirmGone = async (write) => {
  records.delete(write.request.event_id);
  await settle(() => write.resolve({ type: 'events_changed', id: write.id, event_ids: [] }));
};
let leftTimeline = false, flashedTarget = false, watchingTarget = false;
const observer = new MutationObserver(() => {
  leftTimeline ||= !!q('.settings-page') || !q('.timeline-page');
  flashedTarget ||= watchingTarget && !!card(target);
});
try {
  await settle(() => root.render(React.createElement(App)));
  count(3);
  const main = q('main.main-area');
  main.scrollTop = 174;
  observer.observe(main.parentElement, { subtree: true, childList: true, characterData: true });
  // Export uses its own dialog but must not take the user to Settings.
  await click(card(target));
  await click(q('.detail-menu summary'));
  await click(button('导出'));
  assert(q('.data-dialog') && !q('.detail-drawer'));
  assert.equal(q('main.main-area'), main);
  await click(all('.data-dialog button').find(el => el.textContent === '取消'));
  assert(!q('.data-dialog'));
  await click(q('.draft-return'));
  assert.equal(q('.detail-title-trigger').textContent, target.title);
  await click(q('.detail-menu summary'));
  await click(q('.detail-menu summary'));
  assert(q('.detail-drawer') && !q('.detail-menu[open]'));
  await click(q('.detail-menu summary'));
  await settle(() => button('删除事件').dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true })));
  assert(q('.detail-drawer') && !q('.detail-menu[open]'));
  assert.equal(writes.length, 0);
  const first = await remove(target);
  watchingTarget = true;
  count(2);
  assert(card(parallel) && card(adjacent));
  assert.equal(main.scrollTop, 174);
  assert.equal(all('.day-map-event.organized').length, 2);
  await focus();
  count(2);
  assert(!card(target), 'ordinary refresh cannot resurface a pending delete');

  // A new search can still resolve to the pending owner on Core. Open
  // the retained text as a range, never the pending ID or its neighbour.
  const input = q('.transcript-search input');
  await settle(() => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(input, '检索');
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
  await click(q('.transcript-search button[type=submit]'));
  const searchStart = requests.length;
  await click(q('.transcript-results li button'));
  assertOriginalText(searchStart, target);
  const beforeFocus = requests.length;
  await focus();
  assert(requests.slice(beforeFocus).some(r => r.type === 'timeline'));
  assertOriginalText(searchStart, target);
  await click(q('[aria-label="关闭详情"]'));

  // Capture a stale snapshot before the acknowledgment, but release it afterwards.
  const old = delayedTimeline = Promise.withResolvers();
  await focus();
  assert(!delayedTimeline);
  await click(card(parallel));
  await confirmGone(first);
  count(2);
  const refresh = delayedTimeline = Promise.withResolvers();
  await settle(() => old.resolve());
  assert(!delayedTimeline, 'a fresh read follows the stale one');
  count(2);
  assert.equal(q('.detail-title-trigger').textContent, parallel.title);
  await settle(() => refresh.resolve());
  assert.equal(q('.detail-title-trigger').textContent, parallel.title);
  assert(!q('.toast'), 'successful deletion is silent');
  await click(q('[aria-label="关闭详情"]'));
  assert.equal(q('main.main-area'), main);
  assert.equal(main.scrollTop, 174);

  // Two independent writes finish out of order. Only the rejected item returns.
  await click(card(parallel));
  const second = await remove(parallel, true);
  await click(card(adjacent));
  const third = await remove(adjacent);
  count(0);
  await settle(() => third.resolve(failure('event_invalid', 'fixture write rejected')));
  count(1);
  assert(card(adjacent) && !card(parallel));
  assert.match(q('.toast').textContent, /未能删除/);
  assert.equal(checks().length, 0);

  // Navigate across dates during a stalled write, then lose its response.
  await click(q('[aria-label="上一个有记录的日期"]'));
  assert(card(previous));
  await click(q('[aria-label="下一个有记录的日期"]'));
  count(1);
  assert(card(adjacent) && !card(parallel));
  const check = delayedCheck = Promise.withResolvers();
  await settle(() => second.reject(Error('lost response')));
  assert.deepEqual(checks(), [{ type: 'event_detail', event_id: parallel.id, offset: 0, limit: 1 }]);
  count(1);
  records.delete(parallel.id);
  await settle(() => check.resolve(failure('event_not_found', 'event not found')));
  delayedCheck = null;
  await focus();
  count(1);
  assert(!card(parallel));

  // A changed revision survives. A lost acknowledgment with an existing ID
  // cannot justify deleting that newer version or replaying the first write.
  await click(card(adjacent));
  const conflict = await remove(adjacent);
  const revised = { ...adjacent, revision: adjacent.revision + 1, title: '新版本事件' };
  records.set(adjacent.id, revised);
  await settle(() => conflict.resolve(failure('event_invalid', 'event revision conflict or event not found')));
  assert(card(revised));
  assert.match(q('.toast').textContent, /已更新/);
  await click(card(revised));
  const lost = await remove(revised);
  await settle(() => lost.reject(Error('lost response')));
  assert(card(revised));
  assert.match(q('.toast').textContent, /未能确认/);
  assert.deepEqual(checks().map(r => r.event_id), [parallel.id, adjacent.id, revised.id]);

  // An in-flight draft lookup holds a timeline snapshot with the deleted
  // owner. Its reply arrives after both the write and a fresh day read.
  await click(card(revised));
  const note = q('.note-composer textarea');
  const text = '保留未提交的笔记';
  await settle(() => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set.call(note, text);
    note.dispatchEvent(new Event('input', { bubbles: true }));
  });
  assert.equal(getDrafts()[0].item.id, revised.id);
  const last = await remove(revised);
  await click(q('.draft-count'));
  const draftStart = requests.length;
  const lookup = delayedTimeline = Promise.withResolvers();
  await click(q('.draft-link'));
  assert(!delayedTimeline && !q('.detail-drawer'));
  await confirmGone(last);
  assert.equal(requests.slice(draftStart).filter(r => r.type === 'timeline').length, 2);
  count(0);
  await settle(() => lookup.resolve());
  assertOriginalText(draftStart, revised);
  assert.equal(q('.note-composer textarea')?.value, text);
  assert.equal(getDrafts().length, 1);
  assert.equal(writes.length, 6);
  assert.deepEqual(cleanup, []);
  assert(!leftTimeline && !flashedTarget, 'no settings or stale-card flash');
  console.log('Event deletion: direct action, immediate scoped dismissal, search and draft preservation, delayed snapshots, independent failures, navigation and lost receipts passed');
} finally {
  observer.disconnect();
  await settle(() => root.unmount());
  clearMocks();
  dom.window.close();
}

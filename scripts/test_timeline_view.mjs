import assert from 'node:assert/strict';
import { test } from 'node:test';
import { daySpan, cardExcerpt, dayMapPoint } from '../src/timeline-view.ts';

// Class order is independent of the timeline behavior under test.
const buttonsWithClass = (html, name) => [...html.matchAll(/<button\b[^>]*\sclass="([^"]*)"[^>]*>/g)]
  .filter(([, names]) => names.split(/\s+/).includes(name))
  .map(([tag]) => tag);

test('hover cursor maps exact track position to local time and keeps the right edge at 24:00', () => {
  const from = new Date(2026,9,18).getTime(), to = new Date(2026,9,19).getTime();
  assert.equal(dayMapPoint(80,100,720,from,to).label,'00:00');
  assert.equal(dayMapPoint(460,100,720,from,to).label,'12:00');
  assert.equal(dayMapPoint(100+720*(17*60+54)/1440,100,720,from,to).label,'17:54');
  assert.equal(dayMapPoint(850,100,720,from,to).label,'24:00');
  assert.equal(dayMapPoint(850,100,720,from,to).x,720);
  for (const args of [[NaN,100,720,from,to],[400,100,0,from,to],[400,100,720,to,from]]) assert.equal(dayMapPoint(...args),null);
  // The local day range can be 23/25 hours; interpolation follows its actual duration.
  for (const hours of [23,25]) assert.equal(dayMapPoint(460,100,720,from,from+hours*3600000).at,from+hours*1800000);
});

test('day spans clip cross-day and future ranges without inflating short durations', () => {
  assert.deepEqual(daySpan(-100, 250, 0, 1000, 600), {left:'0%',width:'25%'});
  assert.deepEqual(daySpan(500, 1200, 0, 1000, 600), {left:'50%',width:'10%'});
  assert.deepEqual(daySpan(500, 501, 0, 1000, 600), {left:'50%',width:'0.1%'});
  assert.deepEqual(daySpan(500, 1200, 0, 1000, 2000), {left:'50%',width:'50%'});
  for (const [a,b] of [[600,700],[-100,0],[1000,1100],[400,400],[500,400],[NaN,100]]) assert.equal(daySpan(a,b,0,1000,600), null);
  assert.equal(daySpan(0,100,0,0,600),null);
});
const item={id:null,manual_range_id:null,preview:{text:'原始摘录',source:'microphone',is_precise:false}};
const note={text:'现场笔记',ocr_text:null,kind:'comment'};
test('hide coarse preserves moment clues without exposing hidden transcript', () => {
  assert.deepEqual(cardExcerpt(item,[note],true),{text:'现场笔记',label:'现场笔记'});
  assert.equal(cardExcerpt(item,[],false).label,'麦克风');
  assert.equal(cardExcerpt({...item,id:'event'},[note],true).text,'暂无内容摘要，打开查看转录');
  assert.equal(cardExcerpt({...item,manual_range_id:'range',preview:{text:'修正后的精转',source:'system',is_precise:true}},[],true).label,'电脑声音');
});
test('empty and legacy summaries use honest placeholders; screenshot text remains bounded', () => {
  assert.equal(cardExcerpt({...item,preview:null},[],false).label,'');
  assert.match(cardExcerpt({...item,preview:undefined},[],false).text,/暂无文字摘录/);
  const result=cardExcerpt({...item,preview:null},[{text:null,ocr_text:'🙂'.repeat(200),kind:'screenshot'}],false);
  assert.equal(Array.from(result.text).length,161);
  assert.equal(result.label,'截图文字');
});

const { monthBoundaries, liveCard } = await import('../src/timeline-view.ts');
test('monthly boundaries respect leap years and year boundaries', () => {
  assert.equal(monthBoundaries(new Date(2024,1,12)).length,30);
  assert.equal(monthBoundaries(new Date(2025,1,12)).length,29);
  const dec=monthBoundaries(new Date(2025,11,12));
  assert.equal(new Date(dec.at(-1)).getFullYear(),2026);
});
test('only newest matching live card glows; pause, errors, history and other sources do not', () => {
  const date=new Date(2026,9,17), now=date.getTime()+18*3600000;
  const live={...item,sources:'microphone',started_ms:now-10000,recording_sources:['microphone']};
  const state={capture_state:'recording',paused_intent:false,storage_paused:false,microphone_phase:'recording',microphone_recording:true,system_phase:'idle',system_recording:false};
  assert.equal(liveCard([live],state,date,now),live);
  assert.equal(liveCard([live],{...state,paused_intent:true},date,now),null);
  assert.equal(liveCard([live],null,date,now),null);
  assert.equal(liveCard([live],state,new Date(2026,9,16),now),null);
  assert.equal(liveCard([{...live,recording_sources:['system']}],state,date,now),null);
  assert.equal(liveCard([live,{...live,started_ms:now,recording_sources:[]}],state,date,now),null);
  assert.equal(liveCard([live,{...live,started_ms:now,processing_state:'moment_only',recording_sources:[]}],state,date,now),live,'an unsealed-tail mark must not hide the active audio card');
  const event={...live,id:'system-event',sources:'system',recording_sources:[]};
  assert.equal(liveCard([event,live],state,date,now),live,'an equally recent event on the other track does not mask an active material');
  assert.equal(liveCard([live,event],state,date,now),live,'the active track is independent of projection order');
  const later={...event,started_ms:now-9000,ended_ms:now-3000};
  assert.equal(liveCard([later,live],state,date,now),live);
  assert.equal(liveCard([live,later],state,date,now),live);
  assert.equal(liveCard([live,{...later,sources:'both'}],state,date,now),null);
});

test('saved moments are timestamp overlays, not a third audio row or a changed recording span', async () => {
  const {createServer}=await import('vite');
  const {createElement}=await import('react');
  const {renderToStaticMarkup}=await import('react-dom/server');
  const server=await createServer({server:{middlewareMode:true},appType:'custom'});
  try {
    const {TimelineView}=await server.ssrLoadModule('/src/TimelineView.tsx');
    const now=Date.now(),date=new Date(now),start=now-600000;
    const live={...item,title:null,started_ms:start,ended_ms:now-1000,sources:'microphone',processing_state:'pending_fit',recording_sources:['microphone']};
    const state={capture_state:'recording',paused_intent:false,storage_paused:false,microphone_phase:'recording',microphone_recording:true};
    const marks=['mark','comment','screenshot'].map((kind,index)=>({id:kind,kind,anchor_ms:start+(index+1)*60000}));
    const props={date,items:[],materials:[live],gaps:[],recordingState:state,loading:false,hideCoarse:true};
    const render=moments=>renderToStaticMarkup(createElement(TimelineView,{...props,moments}));
    const before=render([]), after=render(marks);
    assert.equal((after.match(/class="day-map-row"/g)||[]).length,2);
    assert.equal(buttonsWithClass(after, 'day-map-moment').length,3);
    assert.match(after,/aria-label="重点 · /);
    assert.match(after,/aria-label="笔记 · /);
    assert.match(after,/aria-label="截图 · /);
    const bands=html=>buttonsWithClass(html, 'day-map-event');
    assert.ok(bands(before).length > 0);
    assert.deepEqual(bands(after),bands(before),'saving a mark must not affect audio color or range');
    const outside=[{id:'yesterday',kind:'mark',anchor_ms:new Date(date.getFullYear(),date.getMonth(),date.getDate()).getTime()-1},{id:'future',kind:'mark',anchor_ms:now+60000}];
    assert.doesNotMatch(render(outside),/day-map-moment /);
  } finally { await server.close(); }
});

test('rendered live cards name the ongoing recording and use an open time range', async () => {
  const { createServer } = await import('vite');
  const { createElement } = await import('react');
  const { renderToStaticMarkup } = await import('react-dom/server');
  const server = await createServer({server:{middlewareMode:true},appType:'custom'});
  try {
    const { TimelineView } = await server.ssrLoadModule('/src/TimelineView.tsx');
    const date=new Date(), now=date.getTime();
    const live={...item,title:null,started_ms:now-10000,ended_ms:now,processing_state:'pending_fit',sources:'microphone',recording_sources:['microphone']};
    const state={capture_state:'recording',paused_intent:false,storage_paused:false,microphone_phase:'recording',microphone_recording:true};
    const render=(recordingState,entry=live)=>renderToStaticMarkup(createElement(TimelineView,{date,items:entry.id?[entry]:[],materials:entry.id?[]:[entry],gaps:[],moments:[],recordingState,loading:false,hideCoarse:false}));
    assert.match(render(state), /<h3>实时记录内容<\/h3>/);
    assert.match(render(state), /至今/);
    const statusLabels=html=>[...html.matchAll(/<span class="event-card-state[^"]*"[^>]*>(.*?)<\/span>/g)].map(match=>match[1]);
    assert.deepEqual(statusLabels(render(state)),['正在记录']);
    assert.match(render(state),/recording-label">正在记录<\/span><\/div><h3>/);
    assert.doesNotMatch(render(state), /待整理/);
    for(const processing_state of ['pending_fit','fitting','pending_asr','transcribing','transcribed']) {
      assert.deepEqual(statusLabels(render(state,{...live,processing_state})),['正在记录']);
    }
    assert.deepEqual(statusLabels(render({...state,paused_intent:true})),[]);
    for (const [processing_state, label] of Object.entries({fit_credentials_unavailable:'整理受阻 · 无法读取密钥',fit_retrying:'整理异常 · 等待重试',fit_failed:'事件整理失败'})) {
      const html=render(state,{...live,processing_state});
      assert.match(html,/正在记录/);
      assert.deepEqual(statusLabels(html),[label,'正在记录']);
    }
    for(const [processing_state,label] of [['analysis_failed','本地语音分析失败'],['asr_failed','精转失败'],['partial_asr_failed','部分精转失败 · 已完成文字保留']]) {
      assert.deepEqual(statusLabels(render(state,{...live,processing_state})),[label,'正在记录']);
    }
    assert.deepEqual(statusLabels(render(state,{...live,local_analysis_failures:2})),['部分本地分析失败 · 2 项','正在记录']);
    const completed=render(null,{...live,id:'named',title:'讨论',processing_state:'partial_transcript',transcription:{total:5,complete:5,empty:1,boundary_clipped:false}});
    assert.match(completed,/精转完成 · 1 段无文字/);
    assert.doesNotMatch(completed,/精转中|部分精转/);
    const blockedNamed=render(state,{...live,id:'named',title:'讨论',processing_state:'transcribed',fit_state:'fit_credentials_unavailable'});
    assert.match(blockedNamed,/正在记录/);
    assert.match(blockedNamed,/整理受阻 · 无法读取密钥/);
    assert.deepEqual(statusLabels(blockedNamed),['整理受阻 · 无法读取密钥','正在记录']);
    assert.doesNotMatch(blockedNamed,/精转完成/);
    for (const [processing_state, label] of [['pending_asr','待精转'],['transcribed','精转完成']]) {
      const partial=render(null,{...live,id:'named',processing_state,local_analysis_failures:2});
      assert.match(partial,/部分本地分析失败 · 2 项/);
      assert.ok(partial.includes(label));
    }
    assert.doesNotMatch(completed,/部分本地分析失败/);
    const partlyFitted=render(null,{...live,id:'named',title:'讨论',processing_state:'transcribed',fit_state:'fit_failed'});
    assert.match(partlyFitted,/部分整理失败/);
    assert.match(partlyFitted,/精转完成/);
    assert.equal(buttonsWithClass(render(null),'event-card').length,0);
    assert.doesNotMatch(render(null), /至今/);
    assert.match(render(state,{...live,id:'named',title:'项目讨论'}), /<h3>项目讨论<\/h3>/);
    const summarized=render(null,{...live,id:'named',title:'项目讨论',summary:'讨论了页面布局，倾向保留色块。'});
    assert.doesNotMatch(summarized,/内容摘要 · 麦克风/);
    const metadata=summarized.match(/class="event-card-meta"[\s\S]*?<\/div>/)?.[0];
    assert(metadata?.includes("麦克风"));
    assert.doesNotMatch(metadata,/内容摘要|粗转|精转(?!完成)/);
    assert.match(summarized,/讨论了页面布局，倾向保留色块。/);
    assert.doesNotMatch(summarized,/原始摘录/);
    assert.match(render(null,{...live,id:'legacy',title:'历史事件'}),/暂无内容摘要，打开查看转录/);
  } finally { await server.close(); }
});

test('unconfirmed materials are map targets without becoming cards', async () => {
  const { createServer } = await import('vite');
  const { createElement } = await import('react');
  const { renderToStaticMarkup } = await import('react-dom/server');
  const server = await createServer({server:{middlewareMode:true},appType:'custom'});
  try {
    const { TimelineView } = await server.ssrLoadModule('/src/TimelineView.tsx');
    const date=new Date(2020,0,15), start=date.getTime()+16*3600000;
    for(const processing_state of ['fit_failed','fit_retrying','fit_credentials_unavailable','raw_audio']) {
      const failed={...item,id:null,manual_range_id:null,title:null,sources:'microphone',started_ms:start,ended_ms:start+900000,processing_state,local_analysis_failures:processing_state==='raw_audio'?1:undefined,recording_sources:[]};
      const html=renderToStaticMarkup(createElement(TimelineView,{date,items:[],materials:[failed],gaps:[],moments:[],recordingState:null,loading:false,hideCoarse:true}));
      assert.equal(buttonsWithClass(html,'event-card').length,0);
      assert.equal(buttonsWithClass(html,'day-map-event').length,1);
      assert.match(html,/16:00/);
      assert.match(html,/暂无已确认事件/);
      assert.doesNotMatch(html,/原始摘录|这一天没有记录/);
    }
  } finally { await server.close(); }
});

test('event cards use generated summary independently of transcript state and coarse filter', () => {
  const event={...item,id:'event',sources:'microphone',summary:'比较了布局方案，倾向保留色块。'};
  for(const hide of [true,false]) {
    assert.deepEqual(cardExcerpt(event,[note],hide),{text:event.summary,label:'麦克风'});
    for(const summary of [null,undefined,'  ']) {
      assert.equal(cardExcerpt({...event,summary},[note],hide).text,'暂无内容摘要，打开查看转录');
    }
  }
  assert.equal(cardExcerpt({...event,id:null},[],false).text,'原始摘录');
});

test('date header retains selected day while month availability is unknown or empty', async () => {
  const { createServer } = await import('vite');
  const { createElement } = await import('react');
  const { renderToStaticMarkup } = await import('react-dom/server');
  const server = await createServer({server:{middlewareMode:true},appType:'custom'});
  try {
    const { TimelineView } = await server.ssrLoadModule('/src/TimelineView.tsx');
    for(const recordedDays of [null,[]]) {
      const html=renderToStaticMarkup(createElement(TimelineView,{date:new Date(2026,9,7),recordedDays,items:[],gaps:[],moments:[],recordingState:null,loading:true,hideCoarse:false}));
      assert.doesNotMatch(html,/暂无记录/);
      assert.match(html,/aria-current="date"/);
      assert.match(html,/10月7日/);
    }
  } finally { await server.close(); }
});


test('only live material contributes a card while both periods remain on the map', async () => {
  const { createServer } = await import('vite');
  const { createElement } = await import('react');
  const { renderToStaticMarkup } = await import('react-dom/server');
  const server = await createServer({server:{middlewareMode:true},appType:'custom'});
  try {
    const { TimelineView } = await server.ssrLoadModule('/src/TimelineView.tsx');
    const date=new Date(), now=date.getTime();
    const live={...item,title:null,started_ms:now-10000,ended_ms:now,processing_state:'pending_fit',sources:'microphone',recording_sources:['microphone']};
    const history={...live,started_ms:now-30000,ended_ms:now-20000,recording_sources:[],preview:{...item.preview,text:'历史粗转摘录'}};
    const state={capture_state:'recording',paused_intent:false,storage_paused:false,microphone_phase:'recording',microphone_recording:true};
    const render=(recordingState,selected=date)=>renderToStaticMarkup(createElement(TimelineView,{date:selected,items:[],materials:selected===date?[history,live]:[],gaps:[],moments:[],recordingState,loading:false}));
    const active=render(state);
    assert.match(active, /<h3>实时记录内容<\/h3>/);
    assert.match(active, /至今/);
    assert.match(active, /原始摘录/);
    assert.doesNotMatch(active, /历史粗转摘录/);
    assert.match(active,/record-count">1/);
    for(const html of [render(null),render({...state,paused_intent:true})]) {
      assert.doesNotMatch(html, /实时记录内容|原始摘录|历史粗转摘录/);
      assert.match(html,/record-count">0/);
      assert.doesNotMatch(html,/这一天没有记录/);
    }
    const emptyDay=render(state,new Date(now-86400000));
    assert.match(emptyDay, /这一天没有记录/);
    assert.doesNotMatch(emptyDay, /原始摘录|历史粗转摘录/);
  } finally { await server.close(); }
});

test('only confirmed events, manual ranges, live and saved moments appear as cards', async () => {
  const { createServer } = await import('vite');
  const { createElement } = await import('react');
  const { renderToStaticMarkup } = await import('react-dom/server');
  const server = await createServer({server:{middlewareMode:true},appType:'custom'});
  try {
    const { TimelineView } = await server.ssrLoadModule('/src/TimelineView.tsx');
    const now=Date.now(), date=new Date(now);
    const make=(slot,text,extra={})=>({...item,title:null,sources:'microphone',started_ms:now-slot*60000,ended_ms:now-(slot-1)*60000,processing_state:'pending_fit',recording_sources:[],preview:{text,source:'microphone',is_precise:false},...extra});
    const entries=[make(1,'实时摘录',{recording_sources:['microphone']}),make(2,'普通待整理素材'),make(3,'命名原文',{id:'named',title:'命名事件',summary:'事件摘要'}),make(4,'手动范围摘录',{manual_range_id:'range'}),make(5,'失败原文',{processing_state:'fit_failed'}),make(6,'本地失败原文',{processing_state:'raw_audio',local_analysis_failures:2}),make(7,'',{preview:null,processing_state:'moment_only'}),make(8,'',{preview:null})];
    const state={capture_state:'recording',paused_intent:false,storage_paused:false,microphone_phase:'recording',microphone_recording:true};
    const moments=[{id:'note',kind:'comment',anchor_ms:entries[6].started_ms+1000,text:'保留的现场笔记'}];
    const render=recordingState=>renderToStaticMarkup(createElement(TimelineView,{date,items:[entries[2],entries[3],entries[6]],materials:[entries[0],entries[1],entries[4],entries[5],entries[7]],gaps:[],moments,recordingState,loading:false,hideCoarse:true}));
    const html=render(state);
    assert.doesNotMatch(html,/coarse-filter|显示粗转|隐藏粗转/);
    assert.match(html,/create-event/);
    assert.equal(buttonsWithClass(html, 'event-card').length,4);
    assert.match(html,/record-count">4/);
    for(const text of ['实时摘录','事件摘要','手动范围摘录','保留的现场笔记']) assert(html.includes(text),text);
    assert.doesNotMatch(html,/命名原文|普通待整理素材|事件整理失败|失败原文|部分本地分析失败|本地失败原文|暂无文字摘录/);
    const paused=render({...state,paused_intent:true});
    assert.equal(buttonsWithClass(paused, 'event-card').length,3);
    assert.doesNotMatch(paused,/实时摘录/);
    assert.doesNotMatch(paused,/recording-label|coarse-filter/);
  } finally { await server.close(); }
});

test('raw-only, mixed, incomplete and text-only days keep truthful counts and playback hints', async () => {
  const { createServer } = await import('vite');
  const { createElement } = await import('react');
  const { renderToStaticMarkup } = await import('react-dom/server');
  const server=await createServer({server:{middlewareMode:true},appType:'custom'});
  try {
    const {TimelineView} = await server.ssrLoadModule('/src/TimelineView.tsx');
    const date=new Date(2020,0,15), start=date.getTime()+9*3600000;
    const rows=['both','system','microphone'].map((sources,i)=>({...item,preview:null,sources,started_ms:start+i*600000,ended_ms:start+i*600000+300000,processing_state:'raw_audio',has_audio:true}));
    const render=(items,extra={})=>renderToStaticMarkup(createElement(TimelineView,{date,items,moments:[],gaps:[],recordingState:null,loading:false,hideCoarse:true,...extra}));
    const raw=render([],{materials:rows});
    assert.match(raw,/record-count">0/);
    assert.equal(buttonsWithClass(raw, 'event-card').length,0);
    assert.equal(buttonsWithClass(raw, 'day-map-event').length,4);
    assert.match(raw,/暂无已确认事件/);
    const screenshot=Array.from({length:232},(_,i)=>({...rows[2],started_ms:start+i*60000,ended_ms:start+i*60000+3000,fit_state:'fit_retrying',processing_state:'fit_retrying'}));
    const retrying=render([],{materials:screenshot});
    assert.match(retrying,/record-count">0/);
    assert.equal(buttonsWithClass(retrying,'event-card').length,0);
    assert.equal(buttonsWithClass(retrying,'day-map-event').length,232);
    assert.doesNotMatch(retrying,/整理异常|暂无文字摘录|这一天没有记录/);
    const named={...rows[1],id:'e1',title:'讨论',processing_state:'transcribed'};
    const text={...rows[2],has_audio:false,preview:item.preview,processing_state:'unorganized',audio_coverage:[{source:'microphone',reasons:['cleared_audio'],duration_ms:300000,interval_count:1}]};
    const mixed=render([named],{materials:[...rows.slice(0,2),text]});
    assert.match(mixed,/record-count">1/);
    assert.match(mixed,/讨论/);
    assert.equal(buttonsWithClass(mixed,'day-map-event').length,5);
    assert.doesNotMatch(mixed,/原声已清理|>回听</);
    const saved=render([{...text,manual_range_id:'manual'}]);
    assert.match(saved,/原声已清理/);assert.match(saved,/查看转写/);assert.doesNotMatch(saved,/>回听</);
    const marked=render([{...screenshot[0],has_moments:true}],{moments:[{id:'marker1',kind:'comment',text:'保留笔记',anchor_ms:start+1}]});
    assert.match(marked,/保留笔记/);assert.match(marked,/record-count">1/);
    const delayed=render([{...rows[0],processing_state:'moment_only',has_audio:false,has_moments:true},named]);
    assert.match(delayed,/正在读取现场记录/);assert.match(delayed,/暂无关联录音/);
    const uncertain=render([{...text,manual_range_id:'manual',has_audio:undefined,audio_coverage:[],preview:null}]);
    assert.match(uncertain,/查看详情/);assert.doesNotMatch(uncertain,/已保留原声|>回听</);
    const stale=render([named],{loadError:'temporary'});
    assert.match(stale,/未更新/);assert.match(stale,/讨论/);
  } finally {await server.close();}
});

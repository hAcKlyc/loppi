import assert from 'node:assert/strict';
import { test } from 'node:test';
import { readFile } from 'node:fs/promises';
import { mockIPC, clearMocks } from '@tauri-apps/api/mocks';
import { EntryRequests, commentCanSubmit, commentEnterSubmits } from '../src/entry-api.ts';

globalThis.window = globalThis;
test('comment validates Unicode length, whitespace and IME composition', () => {
 assert.equal(commentCanSubmit('  \n ',false), false);
 assert.equal(commentCanSubmit('确定候选词',true), false);
 assert.equal(commentCanSubmit('🐰'.repeat(5000),false), true);
 assert.equal(commentCanSubmit('🐰'.repeat(5001),false), false);
});
test('an uncertain request retries its original identity, time and text', async () => {
 const calls=[];
 mockIPC((command,args) => {assert.equal(command,'entry_action');calls.push(structuredClone(args.action));return {outcome:calls.length===1?'uncertain':'confirmed',message:null,response:null};});
 const requests=new EntryRequests();
 await requests.send('comment',1000,'原评论');
 assert.equal(requests.isUncertain('comment'),true);
 await requests.send('comment',9000,'不可替换的编辑');
 assert.deepEqual(calls[0],calls[1]);
 assert.equal(requests.isUncertain('comment'),false);
 clearMocks();
});
test('pending save prevents duplicate submission while leaving pause available', async () => {
 let finish;
 const calls=[];
 mockIPC((command,args) => {calls.push(args.action.kind);return args.action.kind==='mark'?new Promise(resolve=>{finish=resolve;}):{outcome:'confirmed'};});
 const requests=new EntryRequests();
 const first=requests.send('mark',1000,null);
 await assert.rejects(requests.send('mark',1000,null), /操作正在处理/);
 await requests.send('control',1001,null);
 assert.deepEqual(calls,['mark','control']);
 finish({outcome:'confirmed'});await first;clearMocks();
});
test('a lost bridge reply preserves the operation; a definite rejection allows a new edit', async () => {
 const calls=[];let failure=true;
 mockIPC((_command,args) => {calls.push(structuredClone(args.action));if(failure) {failure=false;throw new Error('reply lost');}return {outcome:'rejected',message:'moment_invalid'};});
 const requests=new EntryRequests();
 await assert.rejects(requests.send('comment',1000,'原文'), /reply lost/);
 assert.equal(requests.isUncertain('comment'),true);
 await requests.send('comment',2000,'改文');
 assert.deepEqual(calls[0],calls[1]);
 await requests.send('comment',3000,'新文');
 assert.notEqual(calls[2].id,calls[1].id);assert.equal(calls[2].text,'新文');clearMocks();
});

test('Enter submits only outside IME; Shift Enter remains a newline', () => {
 const key={key:'Enter',shiftKey:false,keyCode:13,isComposing:false};
 assert.equal(commentEnterSubmits(key,false),true);
 assert.equal(commentEnterSubmits({...key,isComposing:true},false),false);
 assert.equal(commentEnterSubmits(key,true),false);
 assert.equal(commentEnterSubmits({...key,keyCode:229},false),false);
 assert.equal(commentEnterSubmits({...key,shiftKey:true},false),false);
});

test('a second surface checks the original host action, never a second capture', async () => {
  const requests = new EntryRequests();
  const pending={screenshot:['shared-id',true]};
  requests.sync({epoch:2, pending});
  await assert.rejects(requests.send('screenshot',1,null), /操作正在处理/);
  pending.screenshot[1]=false;
  requests.sync({epoch:3,pending});
  mockIPC((cmd,args)=>{
    assert.equal(cmd,'entry_screenshot_result');
    assert.deepEqual(args,{id:'shared-id'});
    return {outcome:'confirmed'};
  });
  await requests.send('screenshot',2,null);
  requests.sync({epoch:3,pending:{}});
  assert.equal(requests.isUncertain('screenshot'),false);
  clearMocks();
});

// A visual-only radius change must not expose painted corners outside the host mask.
test('entry surface corner radii agree with the native pointer masks', async () => {
 const css=await readFile(new URL('../src/entry.css',import.meta.url),'utf8');
 const native=await readFile(new URL('../src-tauri/native/entry.m',import.meta.url),'utf8');
 const tokens=await readFile(new URL('../src/tokens.css',import.meta.url),'utf8');
 const px=name=>Number(tokens.match(new RegExp('--'+name+':\\s*(\\d+)px;'))?.[1]);
 const top=css.match(/\.notch-surface \{[\s\S]*?border-radius:\s*var\(--entry-top-radius\);/);
 const menu=css.match(/\.rabbit-menu \{[\s\S]*?border-radius:\s*var\(--entry-menu-radius\);/);
 const topMask=native.match(/roundedRegion\(NSMakeRect\(0,0,g.width,g.height\),(\d+),p\)/);
 const menuMask=native.match(/roundedRegion\(NSMakeRect\(8,g\.menu_y,g\.width-16,220\),(\d+),p\)/);
 assert.equal(px('rabbit-menu-height'),220);
 assert(top&&menu&&topMask&&menuMask,'Native/CSS geometry declarations must remain inspectable');
 assert.equal(px('entry-top-radius'),Number(topMask[1]),'top bottom-left corner');
 assert.equal(px('entry-top-radius'),Number(topMask[1]),'top bottom-right corner');
 assert.equal(px('entry-menu-radius'),Number(menuMask[1]),'floating menu corners');
});

test('empty host projection does not acknowledge a lost WebView receipt', async () => {
 for (const kind of ['comment','control','screenshot']) {
  const requests=new EntryRequests();
  const project=(epoch,pending)=>requests.sync({epoch,enabled:true,opened_ms:0,pending});
  project(1,{});
  let id;
  mockIPC((cmd,args)=>{
    if (!id) {
      id=args.action.id;
      project(1,{[kind]:[id,true]});
      project(1,{});
      throw Error('reply lost');
    }
    if(kind==='screenshot') {
      assert.equal(cmd,'entry_screenshot_result');
      assert.equal(args.id,id);
    } else {
      assert.equal(args.action.id,id);
      assert.equal(args.action.anchor_ms,10);
    }
    return {outcome:'confirmed'};
  });
  await assert.rejects(requests.send(kind,10,'original'),/reply lost/);
  project(2,{});
  assert(requests.isUncertain(kind));
  await requests.send(kind,20,'different');
  assert(!requests.isUncertain(kind));
  clearMocks();
 }
});

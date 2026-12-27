// Production React in the local WKWebView timing harness.
import React from "react";
import {createRoot} from "react-dom/client";
import {DetailDrawer} from "../src/DetailDrawer";
import "../src/App.css";

const send = async value => JSON.parse(await window.webkit.messageHandlers.bench.postMessage(JSON.stringify(value)));
const frame = () => new Promise(resolve=>requestAnimationFrame(resolve));
const root = createRoot(document.getElementById('root'));
const open = document.getElementById('open');
const noop = ()=>{};
window.isTauri = true;
let reads=0;
window.__TAURI_INTERNALS__ = {
  invoke: async (command, args)=>{
    if(command!=="core_request")return null;
    if(args.request.type==="event_detail" || args.request.type==="detail_window")reads++;
    return send({request:args.request});
  },
};
async function run(){
  const {item, sid, first, n} = window.fixture;
  const samples={ordinary:[],tail:[]};
  for(let i=0;i<n+5;i++) for(const group of ['ordinary','tail']){
    const tail=group==='tail';
    const expected=tail?sid:first;
    const at=tail?item.ended_ms-5000:undefined;
    let start=0;
    open.onclick=()=>{
      reads=0;
      start=performance.now();
      root.render(<DetailDrawer item={item} initialAt={at} people={[]} refreshToken={0}
        onClose={noop} onEdit={noop} onTools={noop} onQueue={noop} onDataAction={noop} onChanged={noop} onMessage={noop}/>);
    };
    open.click();
    for(;;){
      await frame();
      const row=document.querySelector(tail?'.transcript-row.is-current':'.transcript-row');
      const list=document.querySelector('.transcript-list');
      if(row && list && row.dataset.segment===expected && row.querySelector('p')?.textContent==='synthetic'){
        const r=row.getBoundingClientRect(), box=list.getBoundingClientRect();
        if(r.height && r.top<box.bottom && r.bottom>box.top) break;
      }
      if(performance.now()-start>5000)throw Error('missing visible target '+group);
    }
    const ms=performance.now()-start;
    samples[group].push({ms,reads});
    root.render(null);
    do { await frame(); } while(document.querySelector('.detail-drawer'));
  }
  await send({samples});
}
run().catch(error=>send({failure:error.message}));

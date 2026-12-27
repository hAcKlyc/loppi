// All input, history, mutation receipts and host commands stay inside the fixture.
export function makeDraftFixture() {
 const base = new Date().setHours(16,30,0,0);
 const at = base+39*60000;
 const state = {revision:1,enabled_intent:true,paused_intent:true,microphone_enabled:true,system_enabled:true,microphone_phase:'idle',system_phase:'idle',microphone_recording:false,system_recording:false,storage_paused:false,audio_limit_bytes:10737418240,audio_used_bytes:1073741824,disk_free_bytes:21474836480,recording_schedule:{enabled:false,start_minute:480,stop_minute:1380,paused_by_schedule:false,next_at_ms:null,next_action:null,error:null}};
 const rows = ['先确认下次交付时间。','我会发出邀请。','收到，请同时确认场地。'].map((text,i)=>({
  id:'synthetic-'+i,source:'microphone',started_ms:[base,at,at+9000][i],ended_ms:[base,at,at+9000][i]+4000,
  text,speaker:null,revision:1,speaker_revision:1,person_name:null,person_id:null,corrected:false
 }));
 const event = {id:'synthetic-draft',title:'合成会议 · 交付安排',started_ms:base,ended_ms:at+60000,sources:'microphone',revision:1,
  processing_state:'partial_asr_failed',has_audio:false,has_moments:true,coarse_segments:[],precise_segments:[]};
 const moments = [{id:'mark-1',kind:'mark',anchor_ms:at,created_ms:at}];
 const receipts=new Map();
 const fixture = {base,at,rows,event,moments,commands:[],requests:[],generation:1,ranges:[],dropNext:false,unavailable:false};
 const queues=['llm','asr'].map(provider=>({provider,configured:true,paused:false,blocked_reason:null,pending:0,processing:0,failed:0}));
 fixture.respond = async (command,args) => {
  if(command!=='core_request'){
   fixture.commands.push({command,args});
   if(command==='onboarding_status')return{completed:true};
   if(command==='entry_snapshot')return{sequence:1,state,error:null,mode:'top',appearance:'sleeping',control:'resume',detail:null,notice:null};
   if(command==='privacy_status')return{microphone:3,microphone_available:true,screen_and_system_audio:1,tap_required:false,tap_ready:true};
   if(command==='login_item_status')return 1;
   return null;
  }
  const {request:r,requestId:id}=args;
  fixture.requests.push(args);
  const type=r.type;
  if(receipts.has(id))return receipts.get(id);
  if(type==='workflow'&&r.action.op==='config_show')return{result:{ok:true,data:{revision:1,config:{mode:'single',tags:[],auto_asr:{mode:'all',tag_ids:[]},strategies:[]},other_tag:'other'}}};
  if(type==='usage_statistics'){
   const sample={requests:0,count:0,input_tokens:0,output_tokens:0,cached_tokens:0,cost_nano:0,incomplete:0};
   return{type,statistics:{started_ms:r.boundaries[0],currency:'CNY',days:r.boundaries.slice(0,-1).map(started_ms=>({started_ms,covered:true,partial:false,asr:sample,llm:sample}))}};
  }
  if(type==='cloud_status')return{type,queues};
  if(type==='cloud_tasks')return{type,tasks:[]};
  if(type==='review_items')return{type,items:[]};
  if(type==='calendar_days')return{type,days:[]};
  if(type==='calendar_adjacent')return{type,newer_ms:null,older_ms:null};
  if(type==='people')return{type,people:[]};
  if(type==='models')return{type,state:{phase:'ready',speaker_phase:'ready',progress_percent:100,error:null,speaker_error:null}};
  if(type==='timeline')return{type,items:r.from_ms<=base&&base<r.to_ms?[{...event}]:[],gaps:[]};
  if(type==='event_detail')return {type:'event',cleanup_generation:fixture.generation,event:{...event,precise_segments:structuredClone(rows.slice(r.offset,r.offset+r.limit))}};
  if(type==='detail_window'){
   const {at_ms,hit,limit}=r.query;
   if(at_ms<event.started_ms || at_ms>=event.ended_ms)return {type:'error',code:'invalid_time_range',message:'invalid time range'};
   const match=rows.find(row=>hit?row.id===hit.item_id:row.started_ms<=at_ms&&row.ended_ms>at_ms);
   const start=Math.max(0,rows.indexOf(match)-Math.floor(limit/2));
   return {type:'event',cleanup_generation:fixture.generation,event:{...event,precise_segments:structuredClone(rows.slice(start,start+limit))},
    window:{before:null,after:null,hidden_coarse:[],target:match?'matched':hit?'replaced':'gap',matched_id:match?.id??null}};
  }
  if(type==='session_speakers')return {type,speakers:[]};
  if(type==='draft_clears') {
   if(fixture.unavailable) throw Error('offline');
   return {type,generation:fixture.generation,ranges:fixture.ranges.filter(scope=>scope.generation>=r.generation)};
  }
  if(type==='moments')return {type,moments:moments.filter(m=>r.from_ms<=m.anchor_ms&&m.anchor_ms<r.to_ms)};
  if(type==='add_moment'){
   const moment={id,anchor_ms:r.anchor_ms,created_ms:r.anchor_ms,kind:r.kind,text:r.text};
   moments.push(moment);
   receipts.set(id,{type:'moment',moment});
   if(fixture.dropNext){fixture.dropNext=false;throw Error('transport');}
   return receipts.get(id);
  }
  if(type==='correct_text'){
   const row=rows.find(row=>row.id===r.segment_id);
   if(row.revision!==r.expected_revision)return {type:'error',code:'revision_conflict',message:'原文已更新'};
   row.text=r.text;row.revision++;
   receipts.set(id,{type:'ok'});
   return receipts.get(id);
  }
  throw Error('Unexpected fixture request '+type);
 };
 return fixture;
}

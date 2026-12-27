import assert from 'node:assert/strict';
import {test} from 'node:test';
import {scheduleTime,scheduleMinute,nextScheduleAction,scheduleSummary,pausedSchedule} from '../src/recording-schedule.ts';
import {captureStatusView} from '../src/capture-status.ts';

test('time controls round trip every minute and reject incomplete or invalid input',()=>{
 for(let m=0;m<1440;m++) assert.equal(scheduleMinute(scheduleTime(m)),m);
 for(const v of ['', '24:00','23:60','-1:00','8:00','08:1']) assert.equal(scheduleMinute(v),null);
});
test('schedule presentation uses actual capture and reports the next plan separately',()=>{
 const schedule={enabled:true,start_minute:480,stop_minute:1380,paused_by_schedule:true,next_at_ms:new Date(2026,9,21,8).getTime(),next_action:'start',error:null};
 assert.match(nextScheduleAction(schedule),/08:00.*开始录制/);
 assert.match(nextScheduleAction({...schedule,error:'schedule_clock_unavailable'}),/检查系统时间/);
 const snapshot={appearance:'sleeping',control:'resume',error:null,state:{paused_intent:true,recording_schedule:schedule}};
 assert.equal(captureStatusView(snapshot).label,'已按计划暂停');
 assert.equal(captureStatusView(snapshot,new Date(2026,9,21,7,55).getTime()).subtitle,'下次自动开录 今天 08:00');
 assert.equal(captureStatusView({...snapshot,appearance:'listening',state:{...snapshot.state,paused_intent:false,microphone_recording:true}}).label,'正在记录');
 assert.equal(captureStatusView({...snapshot,appearance:'interrupted',state:{...snapshot.state,storage_paused:true}}).label,'空间不足');
});
test('weekday summary preserves legacy daily and marks overnight stops',()=>{
 const day={start_minute:480,stop_minute:1380};
 assert.equal(scheduleSummary(day),'每天 · 08:00–23:00');
 assert.equal(scheduleSummary({...day,weekday_mask:31}),'周一至周五 · 08:00–23:00');
 assert.equal(scheduleSummary({...day,weekday_mask:96}),'周末 · 08:00–23:00');
 assert.equal(scheduleSummary({start_minute:1320,stop_minute:360,weekday_mask:16}),'周五 · 22:00–次日 06:00');
});

test('manual pause reports the actual future start across stop, midnight, weekends and overnight',()=>{
 const time=(day,h,m=0)=>new Date(2026,11,day,h,m).getTime();
 const daily={enabled:true,next_at_ms:time(25,18),next_action:'stop',next_start_ms:time(26,8)};
 const snapshot={appearance:'sleeping',control:'resume',state:{paused_intent:true,recording_schedule:daily}};
 const paused=captureStatusView(snapshot,time(25,17,55));
 assert.equal(paused.label,'已手动暂停');
 assert.equal(paused.subtitle,'下次自动开录 明天 08:00');
 assert.match(paused.plan.stop,/今天 18:00 计划停止/);
 assert.equal(pausedSchedule(daily,time(25,18)).stop,undefined);
 assert.equal(pausedSchedule(daily,time(26,0)).when,'今天 08:00');
 assert.equal(pausedSchedule({...daily,next_start_ms:time(28,8)},time(25,17,55)).when,'12 月 28 日（周一） 08:00');
 assert.equal(pausedSchedule({...daily,next_at_ms:time(26,6),next_start_ms:time(32,22)},time(25,23)).when,'2027 年 1 月 1 日（周五） 22:00');
 assert.equal(pausedSchedule({...daily,enabled:false},time(25,17)).subtitle,'定时录制已关闭');
});
test('an old host stop, invalid or stale time, or unavailable clock is never presented as an automatic start',()=>{
 const now = Date.now();
 for (const extra of [{},{next_start_ms:now},{next_start_ms:Infinity},{error:'unknown',next_start_ms:now+60000}]) {
  const unknown=pausedSchedule({enabled:true,next_action:'stop',next_at_ms:now+30000,...extra},now);
  assert.equal(unknown.subtitle,'计划仍开启 · 下次自动开录时间待确认');
  assert.equal(unknown.check,true); assert.equal(unknown.when,undefined);
 }
 assert.equal(pausedSchedule(undefined,now).subtitle,'计划状态待确认');
});

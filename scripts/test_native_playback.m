// Real AVAudioPlayer/device clock with synthetic silence only, no capture/cloud.
#import "../src-tauri/native/playback.m"
static int completed;
static void ended(uint64_t context,uint64_t buffer,uint64_t epoch,int status) {
  (void)context;(void)buffer;(void)epoch;
  if (status==1) completed++;
}
static NSDictionary *perform(NSDictionary *request) {
  NSData *data=[NSJSONSerialization dataWithJSONObject:request options:0 error:nil];
  char *response=loppi_output_command(data.bytes,data.length,ended);
  NSCAssert(response,@"native response");
  NSDictionary *result=[NSJSONSerialization JSONObjectWithData:[NSData dataWithBytes:response length:strlen(response)] options:0 error:nil];
  free(response); return result;
}
int main() {@autoreleasepool {
 NSDictionary *opened=perform(@{@"type":@"open"});
 NSNumber *context=opened[@"data"][@"context"];
 NSCAssert(context,@"opened context");
 NSCAssert([perform(@{@"type":@"resume",@"context":context,@"epoch":@1})[@"ok"] boolValue],@"resume");
 NSString *wav=[silent_clock_wav() base64EncodedStringWithOptions:0];
 NSMutableArray *buffers=[NSMutableArray array];
 for(int i=0;i<2;i++) {
  NSDictionary *loaded=perform(@{@"type":@"load",@"context":context,@"epoch":@1,@"wav":wav});
  NSCAssert([loaded[@"ok"] boolValue],@"prepared buffer");
  NSCAssert(fabs([loaded[@"data"][@"duration"] doubleValue]-.02)<.0001,@"exact duration");
  [buffers addObject:loaded[@"data"][@"buffer"]];
 }
 NSCAssert(![perform(@{@"type":@"load",@"context":context,@"epoch":@1,@"wav":wav})[@"ok"] boolValue],@"bounded two buffers");
 for(int i=0;i<2;i++) NSCAssert([perform(@{@"type":@"schedule",@"context":context,@"epoch":@1,@"buffer":buffers[i],@"when":@(.1+i*.02)})[@"ok"] boolValue],@"scheduled native clock");
 NSDate *deadline=[NSDate dateWithTimeIntervalSinceNow:2];
 while(completed<2 && deadline.timeIntervalSinceNow>0) [[NSRunLoop currentRunLoop] runUntilDate:[NSDate dateWithTimeIntervalSinceNow:.01]];
 NSCAssert(completed==2,@"native completion callbacks");
 NSCAssert([perform(@{@"type":@"suspend",@"context":context,@"epoch":@3})[@"ok"] boolValue],@"pause");
 NSCAssert(![perform(@{@"type":@"resume",@"context":context,@"epoch":@2})[@"ok"] boolValue],@"late resume rejected");
 NSNumber *newContext=perform(@{@"type":@"open"})[@"data"][@"context"];
 NSCAssert(![perform(@{@"type":@"close",@"context":context,@"epoch":@4})[@"ok"] boolValue],@"late close cannot touch new context");
 NSCAssert([perform(@{@"type":@"close",@"context":newContext,@"epoch":@0})[@"ok"] boolValue],@"close current");
 // An abort after the native update/exit barrier must leave no scheduled
 // player behind. The still-mounted WebView can open a fresh context.
 NSNumber *previous=perform(@{@"type":@"open"})[@"data"][@"context"];
 NSCAssert([perform(@{@"type":@"resume",@"context":previous,@"epoch":@1})[@"ok"] boolValue],@"start before exit");
 NSNumber *pending=perform(@{@"type":@"load",@"context":previous,@"epoch":@1,@"wav":wav})[@"data"][@"buffer"];
 NSCAssert([perform(@{@"type":@"schedule",@"context":previous,@"epoch":@1,@"buffer":pending,@"when":@1})[@"ok"] boolValue],@"pending before exit");
 AVAudioPlayer *player=output.players[pending];
 AVAudioPlayer *clock=output.clock;
 NSCAssert(player && clock,@"native output is live");
 loppi_output_shutdown();
 NSCAssert(!output && !clock.playing && !player.playing && !player.delegate,@"shutdown stops both clocks and pending output");
 NSNumber *restored=perform(@{@"type":@"open"})[@"data"][@"context"];
 NSCAssert(restored && ![previous isEqual:restored],@"new context after interrupted quit");
 NSCAssert(![perform(@{@"type":@"close",@"context":previous,@"epoch":@2})[@"ok"] boolValue],@"late teardown cannot close replacement");
 NSCAssert([perform(@{@"type":@"resume",@"context":restored,@"epoch":@1})[@"ok"] boolValue],@"manual playback after recovery");
 loppi_output_shutdown();
 puts("native playback: bounded buffers, hardware-clock scheduling, completion, pause and stale epochs passed");
 return 0;
}}

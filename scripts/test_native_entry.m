// Exercise the exact native mask, including the explicit activation and drag ownership.
#import "../src-tauri/native/entry.m"
#include <assert.h>

// Drive the production pointer/layout policy without moving the system cursor
// or opening an application window. Only screen geometry/animation is stubbed.
@interface EntryTestWindow : NSObject
@property NSRect frame;
@property BOOL ignoresMouseEvents;
@property BOOL isVisible;
@property BOOL isKeyWindow;
- (void)makeKeyAndOrderFront:(id)sender;
- (void)resignKeyWindow;
- (NSPoint)convertPointToScreen:(NSPoint)point;
@end
@implementation EntryTestWindow
- (void)orderOut:(id)sender { self.isVisible=NO; }
- (void)makeKeyAndOrderFront:(id)sender { (void)sender; }
- (void)resignKeyWindow { self.isKeyWindow=NO; }
- (NSPoint)convertPointToScreen:(NSPoint)point { return NSMakePoint(point.x+self.frame.origin.x,point.y+self.frame.origin.y); }
@end
static int enters, releases, dismissals, presented, focused, dragStarts, dragEnds, toggles;
static __weak LoppiEntry *observedEntry;
static LoppiEntryGeometry dragStartGeometry;
static uint64_t confirmedGeneration;
static void eventReceived(int kind,int value,uint64_t generation) {
  if(kind==5) { if(value) { dragStarts++; dragStartGeometry=observedEntry.geometry; } else dragEnds++; }
  if(kind==10) toggles++;
  if(kind==8) { presented++; confirmedGeneration=generation; }
  if(kind==9) { focused++; confirmedGeneration=generation; }
  if(kind==1 && value) enters++;
  if(kind==7) releases++;
  if(kind==2) dismissals++;
}
static void testMenuBar(void) {
  for(double x=-1920; x<=0; x+=1920) {
    NSRect screen=NSMakeRect(x,200,1440,900);
    for(double offset=0;offset<=1400;offset+=100) {
      NSRect button=NSMakeRect(x+offset,1076,24,24), frame;
      LoppiEntryGeometry g=menuLayout(screen,button,1,YES,&frame);
      assert(NSContainsRect(screen,frame));
      assert(NSMaxY(frame)==NSMinY(button)-4 && g.width==412 && g.height==208);
      if(offset>=206 && offset<1200) assert(NSMidX(frame)==NSMidX(button));
      assert(hitRegion(g,0,1,NO,NSMakePoint(206,100)));
      for(int i=0;i<4;i++)assert(!hitRegion(g,0,1,NO,NSMakePoint(i&1?411:1,i&2?207:1)));
      assert(!hitRegion(g,0,0,NO,NSMakePoint(206,100)));
      assert(menuLayout(screen,button,3,NO,&frame).height==168);
    }
  }
}
@interface FloatingTestScreen : NSObject
@property NSRect visibleFrame;
@end
@implementation FloatingTestScreen
@end
@interface FloatingTestEvent : NSObject
@property NSEventType type;
@property NSWindow *window;
@property NSPoint locationInWindow;
@end
@implementation FloatingTestEvent
@end
@interface FloatingTest : LoppiEntry
@property FloatingTestScreen *screen;
@end
@implementation FloatingTest
- (NSScreen *)floatingScreen { return (NSScreen *)self.screen; }
- (void)moveFloatingTo:(NSPoint)anchor { self.anchor=anchor; [self layout]; }
- (LoppiEntryGeometry)layout {
  NSRect frame;
  self.geometry=floatingLayout(self.screen.visibleFrame,self.anchor,(self.view!=0 || self.feedback) && !self.drag,&frame);
  ((EntryTestWindow *)self.window).frame=frame;
  return self.geometry;
}
@end
static void testFloating(void) {
  // Same production geometry on positive and negative-coordinate displays.
  for(int display=0;display<2;display++) {
    NSRect screen=NSMakeRect(display ? -1920 : 0,display ? -300 : 0,1470,900);
    NSPoint candidates[]={NSMakePoint(NSMinX(screen)+100,NSMidY(screen)),NSMakePoint(NSMaxX(screen)-100,NSMidY(screen)),NSMakePoint(NSMidX(screen),NSMinY(screen)+90),NSMakePoint(NSMidX(screen),NSMaxY(screen)-90)};
    for(int edge=0;edge<4;edge++) {
      NSPoint anchor=floatingAnchor(screen,candidates[edge],YES);
      assert(edge!=0 || anchor.x==NSMinX(screen)+34);
      assert(edge!=1 || anchor.x==NSMaxX(screen)-34);
      assert(edge!=2 || anchor.y==NSMinY(screen)+34);
      assert(edge!=3 || anchor.y==NSMaxY(screen)-34);
      NSRect frame;
      LoppiEntryGeometry g=floatingLayout(screen,anchor,YES,&frame);
      assert(NSContainsRect(screen,frame));
      assert(fabs(frame.origin.x+g.rabbit_x+26-anchor.x)<0.001);
      assert(fabs(NSMaxY(frame)-g.rabbit_y-26-anchor.y)<0.001);
      assert(hitRegion(g,1,1,YES,NSMakePoint(g.rabbit_x+26,g.rabbit_y+26)));
      for(int row=0; row<4; row++) assert(hitRegion(g,1,1,NO,NSMakePoint(60,g.menu_y+30+row*53)));
      assert(!hitRegion(g,1,1,NO,NSMakePoint(8,g.menu_y)));
      if(edge==3) assert(g.menu_y==68 && g.rabbit_y==8);
      NSRect compact; LoppiEntryGeometry c=floatingLayout(screen,anchor,NO,&compact);
      assert(c.rabbit_x==8 && c.rabbit_y==8 && NSContainsRect(screen,compact));
    }
  }
  EntryTestWindow *window=[EntryTestWindow new];
  window.isVisible=YES;
  FloatingTest *e=[FloatingTest new]; e.window=(NSWindow *)window; e.callback=eventReceived;
  observedEntry=e;
  e.screen=[FloatingTestScreen new]; e.screen.visibleFrame=NSMakeRect(0,0,1000,800);
  e.mode=1; e.anchor=NSMakePoint(966,400); [e layout];
  FloatingTestEvent *event=[FloatingTestEvent new]; event.window=e.window;
  event.type=NSEventTypeMouseMoved;
  [e updatePointer:(NSEvent *)event at:e.anchor];
  assert(enters==0 && toggles==0 && !window.ignoresMouseEvents);
  e.view=1; [e layout];
  [e updatePointer:(NSEvent *)event at:NSZeroPoint];
  assert(dismissals==0 && e.view==1 && window.ignoresMouseEvents);
  event.type=NSEventTypeLeftMouseDown;
  [e updatePointer:(NSEvent *)event at:NSZeroPoint];
  assert(dismissals==1);
  e.view=0; [e layout];
  event.locationInWindow=NSMakePoint(e.anchor.x-window.frame.origin.x,e.anchor.y-window.frame.origin.y);
  assert([e checkPointer:(NSEvent *)event]); // Event coordinates, not a later hardware cursor sample.
  event.type=NSEventTypeLeftMouseDragged;
  assert([e updatePointer:(NSEvent *)event at:NSMakePoint(963,400)]);
  assert(!e.drag && toggles==0 && dragStarts==0);
  event.type=NSEventTypeLeftMouseUp;
  assert([e updatePointer:(NSEvent *)event at:NSMakePoint(963,400)]);
  assert(toggles==1 && dragEnds==0 && !e.dragPending);
  e.feedback=YES; [e layout];
  assert(e.geometry.height==296 && e.geometry.rabbit_y==236);
  event.type=NSEventTypeLeftMouseDown;
  assert([e updatePointer:(NSEvent *)event at:e.anchor]);
  event.type=NSEventTypeLeftMouseDragged;
  assert([e updatePointer:(NSEvent *)event at:NSMakePoint(959,400)]);
  assert(e.drag && e.view==0 && dragStarts==1);
  assert(dragStartGeometry.width==68 && dragStartGeometry.height==68);
  assert(dragStartGeometry.rabbit_x==8 && dragStartGeometry.rabbit_y==8);
  assert([e updatePointer:(NSEvent *)event at:NSMakePoint(100,500)]);
  assert(NSEqualPoints(e.anchor,NSMakePoint(100,500)));
  event.type=NSEventTypeLeftMouseUp;
  assert([e updatePointer:(NSEvent *)event at:NSMakePoint(80,510)]);
  assert(!e.drag && !e.dragPending && dragEnds==1 && toggles==1);
  assert(NSEqualPoints(e.anchor,NSMakePoint(34,510)));
  // Unrelated releases cannot save again or become toggles.
  [e updatePointer:(NSEvent *)event at:NSMakePoint(80,510)];
  assert(dragEnds==1 && toggles==1);
  // The last dragged sample can still be below threshold; mouse-up is final.
  e.feedback=NO; e.anchor=NSMakePoint(966,400); [e layout];
  event.type=NSEventTypeLeftMouseDown;
  [e updatePointer:(NSEvent *)event at:e.anchor];
  event.type=NSEventTypeLeftMouseDragged;
  [e updatePointer:(NSEvent *)event at:NSMakePoint(960,400)];
  assert(!e.drag);
  event.type=NSEventTypeLeftMouseUp;
  [e updatePointer:(NSEvent *)event at:NSMakePoint(950,400)];
  assert(toggles==1 && dragStarts==2 && dragEnds==2 && !e.dragPending);
  event.type=NSEventTypeLeftMouseDown;
  assert([e updatePointer:(NSEvent *)event at:e.anchor]);
  void *handle=(__bridge void *)window;
  objc_setAssociatedObject(window,LoppiEntryKey,e,OBJC_ASSOCIATION_RETAIN_NONATOMIC);
  loppi_entry_layout(handle,0,0,0,0,0,1);
  assert(!e.dragPending && !e.drag && toggles==1);
}
@interface TestApplication : NSObject
@property pid_t processIdentifier;
@end
@implementation TestApplication
@end
static void testPointerLifetime(void) {
  EntryTestWindow *window=[EntryTestWindow new];
  LoppiEntry *floating=[LoppiEntry new], *menu=[LoppiEntry new];
  floating.mode=1; floating.window=(NSWindow *)window;
  floating.other=menu; menu.other=floating;
  assert(![floating needsPointer]);
  menu.opening=YES; assert([floating needsPointer]);
  menu.opening=NO; menu.view=1; assert([floating needsPointer]);
  window.isVisible=YES; menu.view=0; assert([floating needsPointer]);
  window.isVisible=NO; menu.feedback=YES; assert(![floating needsPointer]);
  [menu syncPointer];
  assert(!floating.localMonitor && !floating.globalMonitor);
}
static void testHandoff(void) {
  TestApplication *origin=[TestApplication new]; origin.processIdentifier=101;
  for(int reverse=0; reverse<2; reverse++) {
    for(int visible=0; visible<2; visible++) {
      LoppiEntry *floating=[LoppiEntry new]; floating.mode=1; floating.callback=eventReceived;
      floating.opening=!visible; floating.view=visible;
      floating.previous=(NSRunningApplication *)origin;
      int before=dismissals;
      if(reverse) [floating resigned];
      [floating foregroundChanged:101];
      if(!reverse) [floating resigned];
      assert(dismissals==before);
      [floating foregroundChanged:202];
      assert(dismissals==before+1);
    }
  }
}
static void testQuitRouting(void) {
  LoppiEntry *owner=[LoppiEntry new];
  assert(routeQuit(owner,nil)==NSTerminateNow);
  owner.callback=eventReceived;
  assert(routeQuit(owner,nil)==NSTerminateCancel);
  NSAppleEventDescriptor *event=[NSAppleEventDescriptor appleEventWithEventClass:kCoreEventClass
    eventID:kAEQuitApplication targetDescriptor:nil returnID:kAutoGenerateReturnID transactionID:kAnyTransactionID];
  assert(routeQuit(owner,event)==NSTerminateCancel);
  for (NSNumber *reason in @[@(kAEQuitAll),@(kAERestart),@(kAEShutDown),@(kAEReallyLogOut)]) {
    [event setParamDescriptor:[NSAppleEventDescriptor descriptorWithEnumCode:reason.unsignedIntValue] forKeyword:kAEQuitReason];
    assert(routeQuit(owner,event)==NSTerminateNow);
  }
}
int main(void) {
  testQuitRouting();
  testFloating();
  testMenuBar();
  testHandoff();
  testPointerLifetime();
  return 0;
}

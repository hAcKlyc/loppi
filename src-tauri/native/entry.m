#import <AppKit/AppKit.h>
#import <objc/runtime.h>
#import <CoreServices/CoreServices.h>
#import <CoreGraphics/CoreGraphics.h>
#import <QuartzCore/QuartzCore.h>
#include <stdint.h>

typedef void (*LoppiEntryEvent)(int, int, uint64_t);
typedef struct { double width,height,band,rabbit_x,rabbit_y,top_band,top_shift,menu_y; } LoppiEntryGeometry;
static const void *LoppiEntryKey=&LoppiEntryKey;

// Keep the status button's screen coordinates for this activation. The menu
// bar can retract while the user is typing in a full-screen Space.
static LoppiEntryGeometry menuLayout(NSRect screen, NSRect button, NSInteger view, BOOL detail, NSRect *frame) {
  LoppiEntryGeometry g={0};
  g.band=view ? 24 : 0;
  g.width=view ? 412 : 280;
  g.height=view ? 168+(detail && view==1 ? 40 : 0) : 54;
  g.rabbit_x=16; g.rabbit_y=38;
  double x=MAX(NSMinX(screen), MIN(NSMidX(button)-g.width/2,NSMaxX(screen)-g.width));
  double y=MAX(NSMinY(screen), MIN(NSMinY(button)-4,NSMaxY(screen))-g.height);
  *frame=NSMakeRect(x,y,g.width,g.height);
  return g;
}

static NSPoint floatingAnchor(NSRect visible, NSPoint point, BOOL snap) {
  double left=NSMinX(visible)+34, right=MAX(left,NSMaxX(visible)-34);
  double bottom=NSMinY(visible)+34, top=MAX(bottom,NSMaxY(visible)-34);
  point.x=MIN(MAX(point.x,left),right); point.y=MIN(MAX(point.y,bottom),top);
  if(snap) {
    double distances[]={point.x-left,right-point.x,point.y-bottom,top-point.y};
    int edge=0;
    for(int i=1;i<4;i++) if(distances[i]<distances[edge]) edge=i;
    if(edge==0) point.x=left; else if(edge==1) point.x=right;
    else if(edge==2) point.y=bottom; else point.y=top;
  }
  return point;
}

static LoppiEntryGeometry floatingLayout(NSRect visible, NSPoint anchor, BOOL expanded, NSRect *frame) {
  LoppiEntryGeometry g={0};
  g.width=expanded ? 132 : 68; g.height=expanded ? 296 : 68;
  BOOL down=NSMaxY(visible)-anchor.y<262;
  double x=anchor.x-(expanded && anchor.x>NSMidX(visible) ? 98 : 34);
  double y=anchor.y-(expanded && down ? 262 : 34);
  if(expanded) {
    x=MIN(MAX(x,NSMinX(visible)),NSMaxX(visible)-g.width);
    y=MIN(MAX(y,NSMinY(visible)),NSMaxY(visible)-g.height);
  }
  *frame=NSMakeRect(x,y,g.width,g.height);
  g.rabbit_x=anchor.x-x-26; g.rabbit_y=NSMaxY(*frame)-anchor.y-26;
  g.menu_y=down ? 68 : 8;
  return g;
}

static BOOL roundedRegion(NSRect r, double radius, NSPoint p) {
  if(!NSPointInRect(p,r)) return NO;
  double cx=MIN(MAX(p.x,NSMinX(r)+radius),NSMaxX(r)-radius);
  double cy=MIN(MAX(p.y,NSMinY(r)+radius),NSMaxY(r)-radius);
  return pow(p.x-cx,2)+pow(p.y-cy,2)<=radius*radius;
}
static BOOL hitRegion(LoppiEntryGeometry g, NSInteger mode, NSInteger view, BOOL detail, NSPoint p) {
  (void)detail;
  if(mode==0) return view!=0 && roundedRegion(NSMakeRect(0,0,g.width,g.height),26,p);
  BOOL rabbit=hypot(p.x-g.rabbit_x-26,p.y-g.rabbit_y-26)<=31;
  if(mode==1 && view!=0) {
    if(roundedRegion(NSMakeRect(8,g.menu_y,g.width-16,220),20,p)) return YES;
  }
  return rabbit;
}

@interface LoppiEntry : NSObject
@property (weak) NSWindow *window;
@property LoppiEntryEvent callback;
@property NSMutableArray *tokens;
@property id globalMonitor;
@property id localMonitor;
@property NSInteger mode;
@property NSInteger view;
@property BOOL feedback;
@property BOOL detail;
@property (weak) LoppiEntry *other;
@property NSStatusItem *item;
@property NSRect buttonFrame;
@property NSScreen *buttonScreen;
@property NSInteger icon;
@property BOOL opening;
@property BOOL commentFocus;
@property BOOL focusConfirmed;
@property uint64_t focusGeneration;
@property uint64_t layoutGeneration;

@property BOOL drag;
@property BOOL dragPending;
@property NSPoint dragOrigin;
@property NSPoint dragAnchor;

@property (weak) NSWindow *previousWindow;
@property NSPoint anchor;
@property NSString *displayUUID;
@property NSRunningApplication *previous;
@property LoppiEntryGeometry geometry;

- (LoppiEntryGeometry)layout;
- (void)releaseFocus:(BOOL)restore;
- (BOOL)updatePointer:(NSEvent *)event at:(NSPoint)point;
- (BOOL)confirmFocus;
- (BOOL)ownsKeyboard;

@end

@implementation LoppiEntry
- (instancetype)init { if((self=[super init])) _tokens=[NSMutableArray array]; return self; }
- (void)notify:(int)kind value:(int)value { if(_callback) _callback(kind,value,_layoutGeneration); }
- (BOOL)ownsKeyboard { return NSApp.isActive && _window.isKeyWindow; }
- (BOOL)confirmFocus {
  BOOL confirmed=_commentFocus && (_mode==0 || _view==3) && _view!=0 && [self ownsKeyboard];
  if(confirmed && !_focusConfirmed) {
    _focusConfirmed=YES;
    if(_callback) _callback(9,1,_focusGeneration);
  }
  return confirmed;
}
- (void)toggleMenu:(NSStatusBarButton *)sender {
  _buttonFrame=[sender.window convertRectToScreen:[sender convertRect:sender.bounds toView:nil]];
  _buttonScreen=sender.window.screen;
  if(!_buttonScreen || !NSIntersectsRect(_buttonFrame,_buttonScreen.frame) || NSMidY(_buttonFrame)<NSMidY(_buttonScreen.frame)) {
    // A system item can be registered before WindowServer places its button.
    _buttonFrame=NSZeroRect;
    return;
  }
  [self notify:10 value:0];
}
- (NSString *)uuid:(NSScreen *)screen {
  CGDirectDisplayID did=[screen.deviceDescription[@"NSScreenNumber"] unsignedIntValue];
  CFUUIDRef uuid=CGDisplayCreateUUIDFromDisplayID(did);
  NSString *value=uuid ? CFBridgingRelease(CFUUIDCreateString(NULL,uuid)) : @"";
  if(uuid) CFRelease(uuid); return value;
}
- (NSScreen *)floatingScreen {
  for(NSScreen *s in NSScreen.screens) if([[self uuid:s] isEqualToString:_displayUUID]) return s;
  return NSScreen.screens.firstObject;
}
- (BOOL)hit:(NSPoint)point {
  NSRect f=_window.frame;
  NSPoint p=NSMakePoint(point.x-f.origin.x,NSMaxY(f)-point.y);
  return hitRegion(_geometry,_mode,_view,_detail,p);
}
- (BOOL)hitRabbit:(NSPoint)point {
  NSRect f=_window.frame;
  NSPoint p=NSMakePoint(point.x-f.origin.x,NSMaxY(f)-point.y);
  return hitRegion(_geometry,1,0,NO,p);
}
- (BOOL)checkPointer:(NSEvent *)event {
  NSPoint point=event.window ? [event.window convertPointToScreen:event.locationInWindow] : NSEvent.mouseLocation;
  return [self updatePointer:event at:point];
}
- (void)moveFloatingTo:(NSPoint)anchor {
  _anchor=anchor;
  for(NSScreen *s in NSScreen.screens) if(NSPointInRect(anchor,s.frame)) { _displayUUID=[self uuid:s]; break; }
  [self layout];
}
- (void)finishDrag {
  _dragPending=NO; _drag=NO;
  _anchor=floatingAnchor([self floatingScreen].visibleFrame,_anchor,YES);
  [self layout]; [self notify:5 value:0];
}
- (BOOL)updatePointer:(NSEvent *)event at:(NSPoint)point {
  // One native owner handles the entire physical gesture, including release
  // outside the WebView. Do not start AppKit dragging after asynchronous IPC.
  if(_mode==1 && _window.isVisible && event.type==NSEventTypeLeftMouseDown && event.window==_window && [self hitRabbit:point]) {
    _dragPending=YES; _dragOrigin=point; _dragAnchor=_anchor;
    _window.ignoresMouseEvents=NO;
    return YES;
  }
  if(_dragPending) {
    if(event.type==NSEventTypeLeftMouseDragged || event.type==NSEventTypeLeftMouseUp) {
      double dx=point.x-_dragOrigin.x, dy=point.y-_dragOrigin.y;
      BOOL started=!_drag && hypot(dx,dy)>=7;
      if(started) {
        _drag=YES; _view=0;
      }
      if(_drag) [self moveFloatingTo:NSMakePoint(_dragAnchor.x+dx,_dragAnchor.y+dy)];
      // Publish the compact geometry, including when a feedback bubble was
      // already visible. The final mouse-up sample also participates in the
      // threshold: a fast/coalesced drag must never become a mark.
      if(started) [self notify:5 value:1];
      if(event.type==NSEventTypeLeftMouseUp) {
        if(_drag) [self finishDrag];
        else { _dragPending=NO; if([self hitRabbit:point]) [self notify:10 value:0]; }
      }
      return YES;
    }
    if(!event) return NO;
  }
  BOOL hit=_window.isVisible && [self hit:point];
  _window.ignoresMouseEvents=!hit;
  if(event && (event.type==NSEventTypeLeftMouseDown || event.type==NSEventTypeRightMouseDown)
     && !hit && (_view!=0 || _opening)) {
    // The button's action is a toggle, not a click outside followed by an open.
    if(_item && event.window && event.window==_item.button.window && event.type==NSEventTypeLeftMouseDown) return NO;
    [self notify:2 value:0];
  }
  return NO;
}
- (LoppiEntryGeometry)layout {
  NSScreen *s=_mode==0 ? (_buttonScreen ?: _item.button.window.screen ?: NSScreen.mainScreen) : [self floatingScreen];
  if(!s) return _geometry;

  LoppiEntryGeometry g={0};
  NSRect frame;
  if(_mode==0) {
    if(!_view && !_feedback) return _geometry;
    NSRect button=_buttonFrame;
    if(NSIsEmptyRect(button)) {
      NSStatusBarButton *b=_item.button;
      button=[b.window convertRectToScreen:[b convertRect:b.bounds toView:nil]];
      if(NSIsEmptyRect(button)) button=NSMakeRect(NSMidX(s.frame),NSMaxY(s.visibleFrame),1,1);
    }
    g=menuLayout(s.frame,button,_view,_detail,&frame);
    _window.level=NSStatusWindowLevel;
  } else {
    NSRect visible=s.visibleFrame;
    if(!_displayUUID && !_drag) _anchor=NSMakePoint(NSMaxX(visible)-54,NSMinY(visible)+54);
    if(!_drag) _anchor=floatingAnchor(visible,_anchor,YES);
    g=floatingLayout(visible,_anchor,!_drag && (_view!=0 || _feedback),&frame);
    if(!_drag && (_view==3 || (_view!=0 && _detail) || _feedback)) {
      // Keep the rabbit anchored while widening just the menu hit region.
      g.width=320; frame.size.width=g.width;
      frame.origin.x=MIN(MAX(_anchor.x-(_anchor.x>NSMidX(visible) ? g.width-34 : 34),NSMinX(visible)),NSMaxX(visible)-g.width);
      g.rabbit_x=_anchor.x-frame.origin.x-26;
    }
    _displayUUID=[self uuid:s]; _window.level=NSFloatingWindowLevel;
  }
  _geometry=g;
  [_window setFrame:frame display:YES];
  [self checkPointer:nil];
  return g;
}
- (BOOL)route:(NSEvent *)event {
  // Process the physical gesture once. Passing the same down to both
  // surfaces lets a single click switch menus without swallowing that click.
  // On a rabbit press keep the other panel alive until the native release
  // decides whether this was a toggle or a drag.
  if(_window.isVisible && event.type==NSEventTypeLeftMouseDown && event.window==_window &&
     [self hitRabbit:[_window convertPointToScreen:event.locationInWindow]]) return [self checkPointer:event];
  if(_other && event.window && event.window==_other.item.button.window && event.type==NSEventTypeLeftMouseDown) return NO;
  if(_other.opening || _other.view) [_other checkPointer:event];
  return _window.isVisible && [self checkPointer:event];
}
- (void)resetScreen {
  if(_drag) [self finishDrag];
  _dragPending=NO; _buttonFrame=NSZeroRect; _buttonScreen=nil;
  [self notify:3 value:0];
  [self layout];
}
// Resigning our own activation may be the expected consequence of handing
// off from the editor to the non-activating compact menu. A different app
// taking over is still a cancellation in either notification order.
- (void)foregroundChanged:(pid_t)pid {
  if((_opening || _view) && pid!=_previous.processIdentifier) [self notify:2 value:0];
}
- (void)resigned {
  if(_commentFocus && (_view || _opening)) [self notify:2 value:0];
}
- (BOOL)needsPointer {
  return _window.isVisible || _other.opening || _other.view!=0;
}
- (void)stopPointer {
  if(_globalMonitor) [NSEvent removeMonitor:_globalMonitor];
  if(_localMonitor) [NSEvent removeMonitor:_localMonitor];
  _globalMonitor=nil; _localMonitor=nil;
}
- (void)syncPointer {
  // Only the floating owner keeps monitor handles. A collapsed system
  // status item and a click-through feedback bubble need no pointer events.
  if(_mode==0) { [_other syncPointer]; return; }
  if(![self needsPointer]) { [self stopPointer]; return; }
  if(!_globalMonitor && !_localMonitor) {
    __weak LoppiEntry *weak=self;
    NSEventMask mask=NSEventMaskMouseMoved|NSEventMaskLeftMouseDown|NSEventMaskLeftMouseDragged|NSEventMaskLeftMouseUp|NSEventMaskRightMouseDown;
    _globalMonitor=[NSEvent addGlobalMonitorForEventsMatchingMask:mask handler:^(NSEvent *e){ [weak route:e]; }];
    _localMonitor=[NSEvent addLocalMonitorForEventsMatchingMask:mask handler:^NSEvent *(NSEvent *e){ return [weak route:e] ? nil : e; }];
  }
}
- (void)install {
  __weak LoppiEntry *weak=self;
  NSNotificationCenter *center=NSNotificationCenter.defaultCenter;
  [_tokens addObject:[center addObserverForName:NSWindowDidBecomeKeyNotification object:_window queue:NSOperationQueue.mainQueue usingBlock:^(NSNotification *n){
    (void)n; [weak confirmFocus];
  }]];
  if(_mode==1) {
    [_tokens addObject:[center addObserverForName:NSApplicationDidChangeScreenParametersNotification object:nil queue:NSOperationQueue.mainQueue usingBlock:^(NSNotification *n){
      (void)n; [weak.other resetScreen]; [weak resetScreen];
    }]];
    [_tokens addObject:[NSWorkspace.sharedWorkspace.notificationCenter addObserverForName:NSWorkspaceDidActivateApplicationNotification object:nil queue:NSOperationQueue.mainQueue usingBlock:^(NSNotification *n) {
      NSRunningApplication *app=n.userInfo[NSWorkspaceApplicationKey];
      if(!app || app.processIdentifier==NSProcessInfo.processInfo.processIdentifier) return;
      // Switching A -> B while the hidden panel is waking does not generate
      // NSApplicationDidResignActive for Loppi.
      [weak.other foregroundChanged:app.processIdentifier];
      [weak foregroundChanged:app.processIdentifier];
    }]];
    for(NSString *name in @[NSWorkspaceActiveSpaceDidChangeNotification,NSWorkspaceDidWakeNotification]) {
      [_tokens addObject:[NSWorkspace.sharedWorkspace.notificationCenter addObserverForName:name object:nil queue:NSOperationQueue.mainQueue usingBlock:^(NSNotification *n){
        [weak.other resetScreen]; [weak resetScreen];
        if([n.name isEqual:NSWorkspaceDidWakeNotification]) [weak notify:13 value:0];
      }]];
    }
  }
  for(NSString *name in @[NSApplicationDidBecomeActiveNotification,NSApplicationDidResignActiveNotification]) {
    [_tokens addObject:[center addObserverForName:name object:nil queue:NSOperationQueue.mainQueue usingBlock:^(NSNotification *n){ (void)n;
      if(!NSApp.isActive) [weak resigned];
      [weak notify:4 value:NSApp.isActive];
      [weak confirmFocus];
    }]];
  }
  [_tokens addObject:[center addObserverForName:NSWindowDidChangeOcclusionStateNotification object:_window queue:NSOperationQueue.mainQueue usingBlock:^(NSNotification *n){ (void)n; [weak notify:6 value:weak.window.isVisible && (weak.window.occlusionState & NSWindowOcclusionStateVisible)!=0]; }]];
}
- (void)releaseFocus:(BOOL)restore {
  if(!_commentFocus) return;
  BOOL owned=NSWorkspace.sharedWorkspace.frontmostApplication.processIdentifier==NSProcessInfo.processInfo.processIdentifier && _window.isKeyWindow;
  _commentFocus=NO;
  _focusConfirmed=NO;
  if(_window.isKeyWindow) [_window resignKeyWindow];
  if(restore && owned && _previousWindow && _previousWindow.isVisible) [_previousWindow makeKeyAndOrderFront:nil];
  if(restore && owned && _previous && !_previous.terminated && _previous.processIdentifier!=NSProcessInfo.processInfo.processIdentifier) {
    if([NSApp respondsToSelector:@selector(yieldActivationToApplication:)]) {
      // Selector availability keeps the Rust-linked macOS 13 binary independent
      // of Clang's newer OS-version availability runtime helper.
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wunguarded-availability-new"
      [NSApp yieldActivationToApplication:_previous];
#pragma clang diagnostic pop
      [_previous activateWithOptions:0];
    } else {
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
      [_previous activateWithOptions:NSApplicationActivateIgnoringOtherApps]; // macOS 13
#pragma clang diagnostic pop
    }
  }
  _previous=nil; _previousWindow=nil;
}
- (void)dispose {
  if(_item) {
    _item.button.target=nil;
    [NSStatusBar.systemStatusBar removeStatusItem:_item];
    _item=nil;
  }
  [self releaseFocus:NO];
  [self stopPointer];
  for(id token in _tokens) { [NSNotificationCenter.defaultCenter removeObserver:token]; [NSWorkspace.sharedWorkspace.notificationCenter removeObserver:token]; }
  [_tokens removeAllObjects];
}
@end

// AppKit's terminate: skips Tao's cancellable ExitRequested. Cancel only
// ordinary quits, then let the same asynchronous coordinator exit via stop:.
// Keep system session termination on the bounded native drain path.
static __weak LoppiEntry *quitOwner;
static NSApplicationTerminateReply routeQuit(LoppiEntry *owner, NSAppleEventDescriptor *event) {
  if (!owner.callback || (event.eventID == kAEQuitApplication &&
      ([event paramDescriptorForKeyword:kAEQuitReason] || [event attributeDescriptorForKeyword:kAEQuitReason])))
    return NSTerminateNow;
  dispatch_async(dispatch_get_main_queue(), ^{ [owner notify:15 value:0]; });
  return NSTerminateCancel;
}
static NSApplicationTerminateReply shouldTerminate(id delegate, SEL cmd, NSApplication *sender) {
  (void)delegate; (void)cmd; (void)sender;
  return routeQuit(quitOwner, NSAppleEventManager.sharedAppleEventManager.currentAppleEvent);
}
static void installQuitHandler(LoppiEntry *owner) {
  // Only add a missing optional method on our own Tao delegate. Never replace
  // an existing handler or change any AppKit class.
  Class cls=NSClassFromString(@"TaoAppDelegateParent");
  if (!cls || object_getClass(NSApp.delegate)!=cls) return;
  SEL sel=@selector(applicationShouldTerminate:);
  if (!class_getInstanceMethod(cls, sel)) {
    struct objc_method_description desc=protocol_getMethodDescription(@protocol(NSApplicationDelegate),sel,NO,YES);
    if (desc.types) class_addMethod(cls,sel,(IMP)shouldTerminate,desc.types);
  }
  if (class_getMethodImplementation(cls,sel)==(IMP)shouldTerminate) quitOwner=owner;
}

static LoppiEntry *entry(void *window) { return objc_getAssociatedObject((__bridge NSWindow *)window,LoppiEntryKey); }
static LoppiEntry *attach(void *window,LoppiEntryEvent callback,NSInteger mode) {
  NSWindow *w=(__bridge NSWindow *)window;
  LoppiEntry *e=[LoppiEntry new]; e.window=w; e.callback=callback;
  objc_setAssociatedObject(w,LoppiEntryKey,e,OBJC_ASSOCIATION_RETAIN_NONATOMIC);
  w.collectionBehavior=NSWindowCollectionBehaviorCanJoinAllSpaces|NSWindowCollectionBehaviorFullScreenAuxiliary|NSWindowCollectionBehaviorCanJoinAllApplications|NSWindowCollectionBehaviorIgnoresCycle;
  w.hidesOnDeactivate=NO; w.hasShadow=NO; w.backgroundColor=NSColor.clearColor;
  w.acceptsMouseMovedEvents=YES;
  w.excludedFromWindowsMenu=YES;
  w.animationBehavior=NSWindowAnimationBehaviorNone;
  w.ignoresMouseEvents=YES;
  e.mode=mode; e.icon=-1;
  [e install];
  return e;
}
void loppi_entry_install(void *window,LoppiEntryEvent callback) {
  installQuitHandler(attach(window,callback,1));
}
void loppi_entry_attach_menu(void *floating,void *window,LoppiEntryEvent callback) {
  LoppiEntry *e=attach(window,callback,0);
  entry(floating).other=e; e.other=entry(floating);
  e.item=[NSStatusBar.systemStatusBar statusItemWithLength:NSSquareStatusItemLength];
  NSStatusBarButton *button=e.item.button;
  if(!button) {
    dispatch_async(dispatch_get_main_queue(), ^{
      NSAlert *alert=[NSAlert new];
      alert.messageText=@"菜单栏兔子暂时不可用";
      alert.informativeText=@"可在「设置 → 通用」中开启悬浮兔子。";
      [alert runModal];
    });
    return;
  }
  button.target=e; button.action=@selector(toggleMenu:);
  button.imagePosition=NSImageOnly;
}
void loppi_entry_status(void *window,int icon,const void *bytes,size_t length,const char *text) {
  LoppiEntry *e=entry(window);
  NSStatusBarButton *button=e.item.button;
  if(!button) return;
  NSString *label=[NSString stringWithUTF8String:text];
  button.toolTip=label; [button setAccessibilityLabel:label];
  if(e.icon==icon) return;
  e.icon=icon;
  NSImage *pose=[[NSImage alloc] initWithData:[NSData dataWithBytes:bytes length:length]];
  if(!pose.valid) {
    NSString *symbol=@[@"waveform",@"moon.zzz.fill",@"ellipsis.circle",@"exclamationmark.triangle",@"exclamationmark.octagon.fill"][icon];
    button.image=[NSImage imageWithSystemSymbolName:symbol accessibilityDescription:label];
    return;
  }
  NSImage *image=[NSImage imageWithSize:NSMakeSize(21,21) flipped:NO drawingHandler:^BOOL(NSRect rect){
    NSGraphicsContext.currentContext.imageInterpolation=NSImageInterpolationHigh;
    [pose drawInRect:rect];
    if(icon==4) {
      [NSColor.systemRedColor setFill];
      [[NSBezierPath bezierPathWithOvalInRect:NSMakeRect(11,0,10,10)] fill];
      [@"!" drawAtPoint:NSMakePoint(14.5,-0.25) withAttributes:@{NSFontAttributeName:[NSFont boldSystemFontOfSize:9],NSForegroundColorAttributeName:NSColor.whiteColor}];
    }
    return YES;
  }];
  image.template=NO; button.image=image;
}
void loppi_entry_begin(void *window) {
  LoppiEntry *e=entry(window);
  e.opening=YES;
  LoppiEntry *prior=e.other;
  BOOL transfer=prior.commentFocus && [prior ownsKeyboard];
  e.previous=transfer ? prior.previous : NSWorkspace.sharedWorkspace.frontmostApplication;
  e.previousWindow=transfer ? prior.previousWindow : (NSApp.isActive ? NSApp.keyWindow : nil);
  if(e.mode==0) {
    // Wake a hidden WKWebView without exposing the previous render.
    e.window.alphaValue=0.01;
    e.window.ignoresMouseEvents=YES;
    [e.window orderFrontRegardless];
  }
  [e syncPointer];
}
void loppi_entry_hide_floating(void *window) {
  LoppiEntry *e=entry(window);
  e.dragPending=NO; e.drag=NO;
  e.view=0; e.opening=NO; e.feedback=NO;
  e.window.ignoresMouseEvents=YES;
  [e.window orderOut:nil];
  [e syncPointer];
}
LoppiEntryGeometry loppi_entry_layout(void *window,int mode,int view,int feedback,int detail,int suppress,uint64_t generation) {
  (void)suppress;
  LoppiEntry *e=entry(window);
  if(e.mode!=mode) { if(e.drag) [e finishDrag]; e.dragPending=NO; }
  if(e.drag) view=0;
  e.layoutGeneration=generation;
  e.opening=NO;
  e.mode=mode; e.view=view; e.feedback=feedback; e.detail=detail;
  if(mode==0 && !view && !feedback) {
    e.window.ignoresMouseEvents=YES;
    [e.window orderOut:nil];
    [e syncPointer];
    e.geometry=(LoppiEntryGeometry){0};
    return e.geometry;
  }
  LoppiEntryGeometry g=[e layout];
  e.window.alphaValue=1;
  if(!e.window.isVisible) [e.window orderFrontRegardless];
  [e checkPointer:nil];
  [e syncPointer];
  return g;
}
int loppi_entry_focus(void *window,int acquire,int restore,uint64_t generation) {
  LoppiEntry *e=entry(window);
  if(acquire) {
    if((e.mode!=0 && e.view!=3) || e.view==0) return 0;
    if(e.commentFocus && [e confirmFocus]) return 1;
    if(!NSApp.isActive && e.previous &&
       NSWorkspace.sharedWorkspace.frontmostApplication.processIdentifier!=e.previous.processIdentifier) {
      [e notify:2 value:0];
      return 0;
    }
    e.commentFocus=YES; e.focusConfirmed=NO; e.focusGeneration=generation;
    if([NSApp respondsToSelector:@selector(activate)]) [NSApp activate];
    else [NSApp activateIgnoringOtherApps:YES]; // macOS 13
    [e.window makeKeyAndOrderFront:nil];
    return [e confirmFocus]; // A request is not proof of activation.
  } else [e releaseFocus:restore!=0];
  return 1;
}
char *loppi_entry_position(void *window) {
  LoppiEntry *e=entry(window); NSScreen *s=[e floatingScreen]; NSRect f=s.visibleFrame;
  NSDictionary *p=@{@"display_uuid":e.displayUUID ?: @"", @"x":@((e.anchor.x-NSMinX(f))/f.size.width), @"y":@((e.anchor.y-NSMinY(f))/f.size.height)};
  NSData *data=[NSJSONSerialization dataWithJSONObject:p options:0 error:nil];
  return strdup([[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding].UTF8String);
}
void loppi_entry_restore(void *window,const char *uuid,double x,double y) {
  LoppiEntry *e=entry(window); e.displayUUID=[NSString stringWithUTF8String:uuid];
  NSScreen *s=[e floatingScreen]; NSRect f=s.visibleFrame;
  e.anchor=NSMakePoint(NSMinX(f)+x*f.size.width,NSMinY(f)+y*f.size.height);
}
uint32_t loppi_entry_window_id(void *window) { return (uint32_t)((__bridge NSWindow *)window).windowNumber; }
void loppi_entry_dispose(void *window) {
  LoppiEntry *e=entry(window);
  [e.window orderOut:nil];
  if (quitOwner==e) quitOwner=nil;
  [e dispose]; objc_setAssociatedObject((__bridge NSWindow *)window,LoppiEntryKey,nil,OBJC_ASSOCIATION_RETAIN_NONATOMIC);
}

int loppi_entry_active(void) { return NSApp.isActive ? 1 : 0; }

LoppiEntryGeometry loppi_entry_geometry(void *window) { return entry(window).geometry; }

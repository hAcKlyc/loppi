#import <Foundation/Foundation.h>
#import <AppKit/AppKit.h>
#import <ServiceManagement/ServiceManagement.h>

// Called on Tauri's main thread, including applicationWillTerminate. A modal
// run loop keeps accessibility and the acknowledgement button responsive.
void loppi_show_exit_error(const char *message) {
  NSAlert *alert = [[NSAlert alloc] init];
  alert.messageText = @"loppi 后台尚未退出";
  alert.informativeText = [NSString stringWithUTF8String:message] ?: @"请稍后重试";
  alert.alertStyle = NSAlertStyleWarning;
  [alert addButtonWithTitle:@"好"];
  [NSApp activateIgnoringOtherApps:YES];
  [alert runModal];
}

// AppKit keeps the confirmation attached to the window which owns the preview.
// Return and Escape must both cancel, regardless of the macOS preferred language.
static NSAlert *cleanupAlert(NSString *prompt) {
  NSAlert *alert = [NSAlert new];
  alert.alertStyle = NSAlertStyleWarning;
  alert.messageText = @"确认清除所选范围的全部数据？";
  alert.informativeText = prompt;
  NSButton *cancel = [alert addButtonWithTitle:@"取消"];
  NSButton *remove = [alert addButtonWithTitle:@"清除全部数据"];
  cancel.keyEquivalent = @"\r";
  remove.keyEquivalent = @"";
  remove.hasDestructiveAction = YES;
  alert.window.initialFirstResponder = cancel;
  return alert;
}

void loppi_confirm_cleanup(void *window, const char *message, void *context,
                           void (*finish)(void *, bool)) {
  NSWindow *owner = (__bridge NSWindow *)window;
  NSString *prompt = message ? [NSString stringWithUTF8String:message] : nil;
  if (!owner.visible || owner.miniaturized || owner.attachedSheet || !prompt.length) {
    finish(context, false);
    return;
  }
  NSAlert *alert = cleanupAlert(prompt);
  // The preview is already in the app. Present on its owner without
  // forcing activation over another app if focus has just changed.
  [owner makeKeyAndOrderFront:nil];
  // A button has only one key equivalent. Keep Return on Cancel and route
  // Escape only while this sheet is the key window.
  id monitor = [NSEvent addLocalMonitorForEventsMatchingMask:NSEventMaskKeyDown
      handler:^NSEvent *(NSEvent *event) {
    if (event.keyCode == 53 && alert.window.isKeyWindow) {
      [owner endSheet:alert.window returnCode:NSModalResponseCancel];
      return nil;
    }
    return event;
  }];
  [alert beginSheetModalForWindow:owner completionHandler:^(NSModalResponse result) {
    if (monitor) [NSEvent removeMonitor:monitor];
    finish(context, result == NSAlertSecondButtonReturn);
  }];
}

int loppi_agent_status(void) {
  if (@available(macOS 13.0, *)) {
    SMAppService *service = [SMAppService loginItemServiceWithIdentifier:@"app.loppi.core"];
    return (int)service.status;
  }
  return -1;
}

int loppi_agent_register(void) {
  if (@available(macOS 13.0, *)) {
    SMAppService *service = [SMAppService loginItemServiceWithIdentifier:@"app.loppi.core"];
    NSError *error = nil;
    return [service registerAndReturnError:&error] ? 0 : (int)error.code;
  }
  return -1;
}

int loppi_agent_unregister(void) {
  if (@available(macOS 13.0, *)) {
    SMAppService *service = [SMAppService loginItemServiceWithIdentifier:@"app.loppi.core"];
    NSError *error = nil;
    return [service unregisterAndReturnError:&error] ? 0 : (int)error.code;
  }
  return -1;
}

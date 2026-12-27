// Build and inspect the actual sheet without displaying it or sending a request.
#import "../src-tauri/native/agent.m"
#include <assert.h>

static void recordCancellation(void *context, bool confirmed) {
  assert(!confirmed);
  (*(int *)context)++;
}

int main(void) {
  @autoreleasepool {
    [NSApplication sharedApplication];
    NSString *prompt = @"2026/12/25 · 16:35:00 至 16:36:00 · 仅麦克风\n会移除《产品周会》的 1 份纪要，重置 2 个标签";
    NSAlert *alert = cleanupAlert(prompt);
    [alert layout];
    assert(!alert.window.visible);
    assert([alert.informativeText isEqualToString:prompt]);
    assert(alert.buttons.count == 2);
    NSButton *cancel = alert.buttons.firstObject;
    NSButton *remove = alert.buttons.lastObject;
    assert([cancel.title isEqualToString:@"取消"]);
    assert([cancel.keyEquivalent isEqualToString:@"\r"]);
    assert(!cancel.hasDestructiveAction);
    assert(!cancel.keyEquivalentModifierMask);
    assert(alert.window.initialFirstResponder == cancel);
    assert(alert.window.defaultButtonCell == cancel.cell);
    assert(cancel.tag == NSAlertFirstButtonReturn);
    assert(remove.tag == NSAlertSecondButtonReturn);
    assert([remove.title isEqualToString:@"清除全部数据"]);
    assert(!remove.keyEquivalent.length && remove.hasDestructiveAction);

    int cancelled = 0;
    loppi_confirm_cleanup(NULL, prompt.UTF8String, &cancelled, recordCancellation);
    assert(cancelled == 1);
    loppi_confirm_cleanup((__bridge void *)alert.window, prompt.UTF8String,
                          &cancelled, recordCancellation);
    assert(cancelled == 2);
    puts("native cleanup: range and effects, default cancel, explicit removal and unavailable owner passed");
    return 0;
  }
}

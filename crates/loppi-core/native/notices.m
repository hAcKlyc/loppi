#import <AppKit/AppKit.h>
#import <UserNotifications/UserNotifications.h>
#import <stdatomic.h>

static _Atomic uint64_t last_action = 0;

@interface LoppiNotificationDelegate : NSObject <UNUserNotificationCenterDelegate>
@end

@implementation LoppiNotificationDelegate
- (void)userNotificationCenter:(UNUserNotificationCenter *)center
       willPresentNotification:(UNNotification *)notification
         withCompletionHandler:(void (^)(UNNotificationPresentationOptions))completion {
    completion(UNNotificationPresentationOptionBanner | UNNotificationPresentationOptionList);
}
- (void)userNotificationCenter:(UNUserNotificationCenter *)center
 didReceiveNotificationResponse:(UNNotificationResponse *)response
          withCompletionHandler:(void (^)(void))completion {
    if ([response.actionIdentifier isEqualToString:UNNotificationDefaultActionIdentifier]) {
        NSNumber *kind = response.notification.request.content.userInfo[@"loppiAction"];
        if (kind) {
            uint64_t millis = (uint64_t)(NSDate.date.timeIntervalSince1970 * 1000);
            atomic_store(&last_action, (millis << 8) | (kind.unsignedLongLongValue & 255));
            NSURL *root = [NSBundle.mainBundle.bundleURL URLByDeletingLastPathComponent];
            while (root.path.length > 1 && ![root.pathExtension isEqualToString:@"app"]) {
                root = [root URLByDeletingLastPathComponent];
            }
            if ([root.pathExtension isEqualToString:@"app"]) {
                NSWorkspaceOpenConfiguration *configuration = [NSWorkspaceOpenConfiguration configuration];
                [NSWorkspace.sharedWorkspace openApplicationAtURL:root
                                                   configuration:configuration
                                               completionHandler:nil];
            }
        }
    }
    completion();
}
@end

static UNUserNotificationCenter *center_for_bundle(void) {
    if (!NSBundle.mainBundle.bundleIdentifier || ![NSBundle.mainBundle.bundleURL.pathExtension isEqualToString:@"app"]) {
        return nil;
    }
    static LoppiNotificationDelegate *delegate;
    static UNUserNotificationCenter *center;
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        delegate = [LoppiNotificationDelegate new];
        center = [UNUserNotificationCenter currentNotificationCenter];
        center.delegate = delegate;
    });
    return center;
}

uint64_t loppi_last_notification_action(void) {
    return atomic_load(&last_action);
}

int loppi_attention_notification(const char *key, const char *title, const char *body, int action) {
    @autoreleasepool {
        UNUserNotificationCenter *center = center_for_bundle();
        if (!center) return 0;
        NSString *identifier = [NSString stringWithUTF8String:key];
        UNMutableNotificationContent *content = [UNMutableNotificationContent new];
        content.title = [NSString stringWithUTF8String:title];
        content.body = [NSString stringWithUTF8String:body];
        content.userInfo = @{@"loppiAction": @(action)};
        UNNotificationRequest *request = [UNNotificationRequest requestWithIdentifier:identifier
                                                                              content:content trigger:nil];
        // This is called by the maintenance thread. Allow it to continue if a
        // system permission prompt is pending. The stable episode ID is reused.
        dispatch_semaphore_t result = dispatch_semaphore_create(0);
        __block NSInteger outcome = 0;
        void (^deliver)(void) = ^{
            [center getDeliveredNotificationsWithCompletionHandler:^(NSArray<UNNotification *> *notifications) {
                for (UNNotification *existing in notifications) {
                    if ([existing.request.identifier isEqualToString:identifier]) {
                        outcome = 1;
                        dispatch_semaphore_signal(result);
                        return;
                    }
                }
                [center addNotificationRequest:request withCompletionHandler:^(NSError *error) {
                    outcome = error ? -1 : 1;
                    dispatch_semaphore_signal(result);
                }];
            }];
        };
        [center getNotificationSettingsWithCompletionHandler:^(UNNotificationSettings *settings) {
            if (settings.authorizationStatus == UNAuthorizationStatusNotDetermined) {
                [center requestAuthorizationWithOptions:UNAuthorizationOptionAlert
                                     completionHandler:^(BOOL granted, NSError *error) {
                    // The app will recheck that the blocker still applies
                    // before submitting anything after this permission dialog.
                    outcome = granted && !error ? 0 : -1;
                    dispatch_semaphore_signal(result);
                }];
            } else if (settings.authorizationStatus == UNAuthorizationStatusDenied) {
                outcome = -1;
                dispatch_semaphore_signal(result);
            } else {
                deliver();
            }
        }];
        if (dispatch_semaphore_wait(result, dispatch_time(DISPATCH_TIME_NOW, 800 * NSEC_PER_MSEC)) != 0) return 0;
        return (int)outcome;
    }
}

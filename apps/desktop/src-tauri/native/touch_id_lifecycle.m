#import <AppKit/AppKit.h>
#import <CoreGraphics/CoreGraphics.h>

#include <stdbool.h>
#include <stdint.h>
#include <unistd.h>

typedef void (*ArcaLifecycleCallback)(uint32_t event, double uptime);

enum {
    ArcaSessionSuspended = 1,
    ArcaSessionUnverified = 2,
};

@interface ArcaLifecycleObserver : NSObject
@property(nonatomic) ArcaLifecycleCallback callback;
@property(nonatomic, strong) NSMutableArray *workspaceTokens;
- (void)screenDidLock:(NSNotification *)notification;
- (void)emit:(uint32_t)event;
@end

@implementation ArcaLifecycleObserver
- (void)screenDidLock:(NSNotification *)notification {
    (void)notification;
    // The distributed lock signal can only restrict access.
    [self emit:ArcaSessionSuspended];
}

- (void)emit:(uint32_t)event {
    if (NSThread.isMainThread) {
        if (self.callback != NULL) {
            self.callback(event, NSProcessInfo.processInfo.systemUptime);
        }
    } else {
        dispatch_async(dispatch_get_main_queue(), ^{
            [self emit:event];
        });
    }
}
@end

// Installation, delivery to Rust, and removal are serialized on the AppKit thread.
static ArcaLifecycleObserver *lifecycleObserver;
static NSString *const screenLocked = @"com.apple.screenIsLocked";

void arca_touch_id_stop_lifecycle(void) {
    if (!NSThread.isMainThread || lifecycleObserver == nil) {
        return;
    }
    lifecycleObserver.callback = NULL;
    NSWorkspace *workspace = NSWorkspace.sharedWorkspace;
    for (id token in lifecycleObserver.workspaceTokens) {
        [workspace.notificationCenter removeObserver:token];
    }
    [NSDistributedNotificationCenter.defaultCenter removeObserver:lifecycleObserver
        name:screenLocked object:nil];
    lifecycleObserver = nil;
}

bool arca_touch_id_start_lifecycle(ArcaLifecycleCallback callback) {
    if (!NSThread.isMainThread || lifecycleObserver != nil || callback == NULL) {
        return false;
    }
    ArcaLifecycleObserver *observer = [ArcaLifecycleObserver new];
    NSMutableArray *tokens = [NSMutableArray array];
    if (observer == nil || tokens == nil) {
        return false;
    }
    observer.callback = callback;
    observer.workspaceTokens = tokens;
    lifecycleObserver = observer;
    NSWorkspace *workspace = NSWorkspace.sharedWorkspace;
    NSNotificationCenter *workspaceCenter = workspace.notificationCenter;
    NSDistributedNotificationCenter *distributedCenter = NSDistributedNotificationCenter.defaultCenter;
    if (workspaceCenter == nil || distributedCenter == nil) {
        arca_touch_id_stop_lifecycle();
        return false;
    }

    // Wake and switch-in invalidate prior proof too, even if a lock signal was missed.
    NSArray<NSNotificationName> *names = @[
        NSWorkspaceWillSleepNotification,
        NSWorkspaceScreensDidSleepNotification,
        NSWorkspaceSessionDidResignActiveNotification,
        NSWorkspaceDidWakeNotification,
        NSWorkspaceScreensDidWakeNotification,
        NSWorkspaceSessionDidBecomeActiveNotification,
        NSWorkspaceWillPowerOffNotification,
    ];
    __weak ArcaLifecycleObserver *weakObserver = observer;
    for (NSNotificationName name in names) {
        uint32_t event = [name isEqualToString:NSWorkspaceWillPowerOffNotification]
            ? ArcaSessionUnverified : ArcaSessionSuspended;
        id token = [workspaceCenter addObserverForName:name object:workspace
            queue:NSOperationQueue.mainQueue usingBlock:^(NSNotification *notification) {
                (void)notification;
                [weakObserver emit:event];
            }];
        if (token == nil) {
            arca_touch_id_stop_lifecycle();
            return false;
        }
        [observer.workspaceTokens addObject:token];
    }
    [distributedCenter addObserver:observer selector:@selector(screenDidLock:)
        name:screenLocked object:nil suspensionBehavior:NSNotificationSuspensionBehaviorDeliverImmediately];

    [observer emit:ArcaSessionSuspended];
    return true;
}

static bool session_supports_fresh_input(CFDictionaryRef session, uid_t user) {
    if (session == NULL
        || CFDictionaryGetValue(session, kCGSessionOnConsoleKey) != kCFBooleanTrue
        || CFDictionaryGetValue(session, kCGSessionLoginDoneKey) != kCFBooleanTrue) {
        return false;
    }
    CFTypeRef sessionUser = CFDictionaryGetValue(session, kCGSessionUserIDKey);
    if (sessionUser == NULL || CFGetTypeID(sessionUser) != CFNumberGetTypeID()
        || [(__bridge NSNumber *)sessionUser unsignedLongLongValue] != user) {
        return false;
    }

    // This undocumented key is a veto only. Its absence is never affirmative
    // proof. The caller must also have observed fresh input in Arca's own window.
    CFTypeRef locked = CFDictionaryGetValue(session, CFSTR("CGSSessionScreenIsLocked"));
    return locked == NULL || locked == kCFBooleanFalse;
}

bool arca_touch_id_session_supports_fresh_input(double timestamp) {
    @autoreleasepool {
        if (!(timestamp >= 0 && timestamp <= NSProcessInfo.processInfo.systemUptime)) {
            return false;
        }
        CFDictionaryRef session = CGSessionCopyCurrentDictionary();
        bool supportsInput = session_supports_fresh_input(session, geteuid());
        if (session != NULL) {
            CFRelease(session);
        }
        return supportsInput;
    }
}

#import "touch_id_lifecycle.m"

#include <assert.h>

static unsigned eventCount;
static uint32_t lastEvent;

static void record_event(uint32_t event, double uptime) {
    assert(NSThread.isMainThread && uptime >= 0);
    eventCount++;
    lastEvent = event;
}

static void check_notifications(void) {
    assert(arca_touch_id_start_lifecycle(record_event));
    assert(eventCount == 1 && lastEvent == ArcaSessionSuspended);
    NSWorkspace *workspace = NSWorkspace.sharedWorkspace;
    NSArray<NSNotificationName> *boundaries = @[
        NSWorkspaceWillSleepNotification,
        NSWorkspaceScreensDidSleepNotification,
        NSWorkspaceSessionDidResignActiveNotification,
        NSWorkspaceDidWakeNotification,
        NSWorkspaceScreensDidWakeNotification,
        NSWorkspaceSessionDidBecomeActiveNotification,
    ];
    for (NSNotificationName name in boundaries) {
        unsigned before = eventCount;
        [workspace.notificationCenter postNotificationName:name object:workspace];
        assert(eventCount == before + 1 && lastEvent == ArcaSessionSuspended);
    }
    // Exercise the distributed receiver without broadcasting a fake system lock.
    unsigned before = eventCount;
    [lifecycleObserver screenDidLock:[NSNotification notificationWithName:screenLocked object:nil]];
    assert(eventCount == before + 1 && lastEvent == ArcaSessionSuspended);
    [workspace.notificationCenter postNotificationName:NSWorkspaceWillPowerOffNotification object:workspace];
    assert(eventCount == before + 2 && lastEvent == ArcaSessionUnverified);

    arca_touch_id_stop_lifecycle();
    before = eventCount;
    [workspace.notificationCenter postNotificationName:NSWorkspaceWillSleepNotification object:workspace];
    assert(eventCount == before);
}

static void check_console_state(void) {
    uid_t user = geteuid();
    NSMutableDictionary *session = [@{
        (__bridge id)kCGSessionOnConsoleKey: @YES,
        (__bridge id)kCGSessionLoginDoneKey: @YES,
        (__bridge id)kCGSessionUserIDKey: @(user),
    } mutableCopy];
    assert(!session_supports_fresh_input(NULL, user));
    assert(session_supports_fresh_input((__bridge CFDictionaryRef)session, user));
    assert(!session_supports_fresh_input((__bridge CFDictionaryRef)session, user + 1));
    session[@"CGSSessionScreenIsLocked"] = @YES;
    assert(!session_supports_fresh_input((__bridge CFDictionaryRef)session, user));
    [session removeObjectForKey:@"CGSSessionScreenIsLocked"];
    [session removeObjectForKey:(__bridge id)kCGSessionLoginDoneKey];
    assert(!session_supports_fresh_input((__bridge CFDictionaryRef)session, user));
    session[(__bridge id)kCGSessionLoginDoneKey] = @YES;
    session[(__bridge id)kCGSessionOnConsoleKey] = @NO;
    assert(!session_supports_fresh_input((__bridge CFDictionaryRef)session, user));
}

int main(void) {
    @autoreleasepool {
        check_notifications();
        check_console_state();
    }
    return 0;
}

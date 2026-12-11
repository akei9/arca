#import "touch_id_keychain.m"

#include <assert.h>
#include <sys/wait.h>

static void check_instance_lock(const char *home) {
    uid_t user = geteuid();
    const char *path = "Library/Application Support/dev.akei9.arca.touch-id/instance.lock";
    int directory = open(home, O_RDONLY | O_DIRECTORY);
    assert(directory >= 0);
    int owner = lock_in_home(home, user);
    assert(owner >= 0);

    pid_t child = fork();
    assert(child >= 0);
    if (child == 0) {
        close(owner);
        _exit(lock_in_home(home, user) < 0 ? 0 : 1);
    }
    int result = 0;
    assert(waitpid(child, &result, 0) == child);
    assert(WIFEXITED(result) && WEXITSTATUS(result) == 0);
    close(owner);

    int new_owner = lock_in_home(home, user);
    assert(new_owner >= 0);
    close(new_owner);

    assert(unlinkat(directory, path, 0) == 0);
    assert(symlinkat("/dev/null", directory, path) == 0);
    assert(lock_in_home(home, user) < 0);
    close(directory);
}

int main(int argc, char **argv) {
    assert(argc == 2);
    @autoreleasepool {
        NSString *appID = @"1234567890.dev.akei9.arca";
        assert(private_access_group(appID, @[appID]));
        assert(!private_access_group(appID, @[appID, @"1234567890.other"]));
        assert(!private_access_group(appID, @[@"1234567890.*"]));
        assert(!private_access_group(@"1234567890.other", @[@"1234567890.other"]));
        assert(!has_release_signature());
        char group[accessGroupSize] = {0};
        assert(!arca_touch_id_signed_access_group(group));
        check_instance_lock(argv[1]);
    }
    return 0;
}

#import "touch_id_keychain.m"

#include <assert.h>
#include <sys/wait.h>

static void check_instance_lock(const char *home) {
    uid_t user = geteuid();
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

    int home_fd = open(home, O_RDONLY | O_DIRECTORY);
    assert(home_fd >= 0);
    int directory = openat(home_fd, "Library/Application Support/dev.akei9.arca.touch-id", O_RDONLY | O_DIRECTORY);
    assert(directory >= 0);
    close(home_fd);

    assert(renameat(directory, "instance.lock", directory, "unlocked-target") == 0);
    int direct = openat(directory, "unlocked-target", O_RDWR | O_NOFOLLOW);
    assert(direct >= 0);
    struct stat target;
    assert(fstat(direct, &target) == 0 && S_ISREG(target.st_mode));
    assert(target.st_uid == user && (target.st_mode & 0777) == 0600 && target.st_nlink == 1);
    assert(flock(direct, LOCK_EX | LOCK_NB) == 0);
    close(direct);

    assert(symlinkat("unlocked-target", directory, "instance.lock") == 0);
    assert(lock_in_home(home, user) < 0);
    assert(unlinkat(directory, "instance.lock", 0) == 0);
    assert(renameat(directory, "unlocked-target", directory, "instance.lock") == 0);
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

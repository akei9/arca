#import <Foundation/Foundation.h>
#import <LocalAuthentication/LocalAuthentication.h>
#import <Security/Security.h>
#import <Security/SecTask.h>

#include <errno.h>
#include <fcntl.h>
#include <os/log.h>
#include <pwd.h>
#include <stdbool.h>
#include <stdint.h>
#include <string.h>
#include <sys/file.h>
#include <sys/stat.h>
#include <unistd.h>

static NSString *const bundleID = @"dev.akei9.arca";
static NSString *const service = @"dev.akei9.arca.touch-id.quick-unlock.v1";
static NSString *const probeAccount = @"entitlement-probe";

enum { credentialSize = 32, accessGroupSize = sizeof("1234567890.dev.akei9.arca") };

typedef enum : uint32_t {
    ArcaKeychainAdd,
    ArcaKeychainInspect,
    ArcaKeychainRead,
    ArcaKeychainDelete,
    ArcaKeychainDeleteAll,
    ArcaKeychainProbe,
    ArcaKeychainBiometryAvailable,
} ArcaKeychainOperation;

static BOOL has_release_signature(void) {
    // Match the Apple Developer ID Application certificate chain and Arca's release team.
    CFStringRef requirementText = CFSTR(
        "identifier \"dev.akei9.arca\" and anchor apple generic"
        " and certificate 1[field.1.2.840.113635.100.6.2.6] exists"
        " and certificate leaf[field.1.2.840.113635.100.6.1.13] exists"
        " and certificate leaf[subject.OU] = \"UC6V9T73H7\""
    );
    SecRequirementRef requirement = NULL;
    if (SecRequirementCreateWithString(requirementText, kSecCSDefaultFlags, &requirement) != errSecSuccess) {
        return NO;
    }

    SecCodeRef selfCode = NULL;
    OSStatus status = SecCodeCopySelf(kSecCSDefaultFlags, &selfCode);
    if (status == errSecSuccess) {
        status = SecCodeCheckValidity(selfCode, kSecCSDefaultFlags, requirement);
        CFRelease(selfCode);
    }
    CFRelease(requirement);
    return status == errSecSuccess;
}

static BOOL private_access_group(NSString *applicationID, NSArray *groups) {
    if (![applicationID isKindOfClass:[NSString class]] || ![groups isKindOfClass:[NSArray class]]
        || groups.count != 1 || ![applicationID isEqual:groups.firstObject]) {
        return NO;
    }
    const char *group = applicationID.UTF8String;
    if (group == NULL || strlen(group) != accessGroupSize - 1
        || strcmp(group + 10, ".dev.akei9.arca") != 0) {
        return NO;
    }
    for (size_t i = 0; i < 10; i++) {
        char c = group[i];
        if (!((c >= 'A' && c <= 'Z') || (c >= '0' && c <= '9'))) {
            return NO;
        }
    }
    return YES;
}

bool arca_touch_id_signed_access_group(char group[static accessGroupSize]) {
    @autoreleasepool {
        if (@available(macOS 10.15, *)) {
            NSBundle *bundle = NSBundle.mainBundle;
            NSURL *profile = [bundle.bundleURL URLByAppendingPathComponent:@"Contents/embedded.provisionprofile"];
            NSNumber *regular = nil;
            if (![bundle.bundleIdentifier isEqualToString:bundleID]
                || ![profile getResourceValue:&regular forKey:NSURLIsRegularFileKey error:NULL]
                || !regular.boolValue || !has_release_signature()) {
                return false;
            }

            SecTaskRef task = SecTaskCreateFromSelf(kCFAllocatorDefault);
            if (task == NULL) {
                return false;
            }
            id applicationID = CFBridgingRelease(SecTaskCopyValueForEntitlement(task, CFSTR("com.apple.application-identifier"), NULL));
            id groups = CFBridgingRelease(SecTaskCopyValueForEntitlement(task, CFSTR("keychain-access-groups"), NULL));
            id getTaskAllow = CFBridgingRelease(SecTaskCopyValueForEntitlement(task, CFSTR("com.apple.security.get-task-allow"), NULL));
            CFRelease(task);

            if ((getTaskAllow != nil && ![getTaskAllow isEqual:@NO]) || !private_access_group(applicationID, groups)) {
                return false;
            }
            return CFStringGetCString((__bridge CFStringRef)applicationID, group, accessGroupSize, kCFStringEncodingASCII);
        }
        return false;
    }
}

static int open_owned_directory(int parent, const char *name, uid_t user, mode_t forbidden) {
    int fd = openat(parent, name, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC);
    if (fd < 0) {
        return -1;
    }
    struct stat info;
    if (fstat(fd, &info) != 0 || info.st_uid != user || (info.st_mode & forbidden) != 0) {
        close(fd);
        return -1;
    }
    return fd;
}

static int lock_in_home(const char *home, uid_t user) {
    int parent = open_owned_directory(AT_FDCWD, home, user, 0022);
    if (parent < 0) {
        return -1;
    }
    int library = open_owned_directory(parent, "Library", user, 0022);
    close(parent);
    if (library < 0) {
        return -1;
    }
    int support = open_owned_directory(library, "Application Support", user, 0022);
    close(library);
    if (support < 0) {
        return -1;
    }
    const char *name = "dev.akei9.arca.touch-id";
    if (mkdirat(support, name, 0700) != 0 && errno != EEXIST) {
        close(support);
        return -1;
    }
    int directory = open_owned_directory(support, name, user, 0077);
    close(support);
    if (directory < 0) {
        return -1;
    }

    // Keep the inode in place so every process contends on the same lock, even after a crash.
    int fd = openat(directory, "instance.lock", O_RDWR | O_CREAT | O_NOFOLLOW | O_CLOEXEC | O_NONBLOCK, 0600);
    close(directory);
    if (fd < 0) {
        return -1;
    }
    struct stat info;
    if (fstat(fd, &info) != 0 || !S_ISREG(info.st_mode) || info.st_uid != user
        || (info.st_mode & 0077) != 0 || info.st_nlink != 1 || flock(fd, LOCK_EX | LOCK_NB) != 0) {
        close(fd);
        return -1;
    }
    return fd;
}

int arca_touch_id_lock_instance(void) {
    uid_t user = geteuid();
    struct passwd entry, *result = NULL;
    char buffer[16384];
    if (getpwuid_r(user, &entry, buffer, sizeof(buffer), &result) != 0
        || result == NULL || entry.pw_dir == NULL || entry.pw_dir[0] != '/') {
        return -1;
    }
    return lock_in_home(entry.pw_dir, user);
}

static NSMutableDictionary *item_query(NSString *group, NSString *account, LAContext *context)
    API_AVAILABLE(macos(10.15)) {
    NSMutableDictionary *query = [@{
        (__bridge id)kSecClass: (__bridge id)kSecClassGenericPassword,
        (__bridge id)kSecAttrService: service,
        (__bridge id)kSecAttrAccessGroup: group,
        (__bridge id)kSecAttrSynchronizable: @NO,
        (__bridge id)kSecUseDataProtectionKeychain: @YES,
        (__bridge id)kSecUseAuthenticationContext: context,
    } mutableCopy];
    if (account != nil) {
        query[(__bridge id)kSecAttrAccount] = account;
    }
    return query;
}

static OSStatus add_credential(NSMutableDictionary *query, const uint8_t bytes[static credentialSize])
    API_AVAILABLE(macos(10.15)) {
    SecAccessControlRef access = SecAccessControlCreateWithFlags(kCFAllocatorDefault,
        kSecAttrAccessibleWhenPasscodeSetThisDeviceOnly, kSecAccessControlBiometryCurrentSet, NULL);
    if (access == NULL) {
        return errSecNotAvailable;
    }
    // Borrow the caller's zeroizing buffer only until the synchronous Security call returns.
    CFDataRef data = CFDataCreateWithBytesNoCopy(kCFAllocatorDefault, bytes, credentialSize, kCFAllocatorNull);
    if (data == NULL) {
        CFRelease(access);
        return errSecAllocate;
    }
    query[(__bridge id)kSecAttrAccessControl] = CFBridgingRelease(access);
    query[(__bridge id)kSecValueData] = CFBridgingRelease(data);
    OSStatus status = SecItemAdd((__bridge CFDictionaryRef)query, NULL);
    [query removeObjectForKey:(__bridge id)kSecValueData];
    return status;
}

static OSStatus copy_credential(NSMutableDictionary *query, uint8_t output[static credentialSize]) {
    query[(__bridge id)kSecReturnData] = @YES;
    query[(__bridge id)kSecMatchLimit] = (__bridge id)kSecMatchLimitOne;
    CFTypeRef result = NULL;
    OSStatus status = SecItemCopyMatching((__bridge CFDictionaryRef)query, &result);
    if (status == errSecSuccess) {
        if (result != NULL && CFGetTypeID(result) == CFDataGetTypeID() && CFDataGetLength(result) == credentialSize) {
            CFDataGetBytes(result, CFRangeMake(0, credentialSize), output);
        } else {
            status = errSecDecode;
        }
    }
    if (result != NULL) {
        CFRelease(result);
    }
    return status;
}

static OSStatus inspect_item(NSMutableDictionary *query) {
    query[(__bridge id)kSecReturnAttributes] = @YES;
    query[(__bridge id)kSecMatchLimit] = (__bridge id)kSecMatchLimitOne;
    CFTypeRef attributes = NULL;
    OSStatus status = SecItemCopyMatching((__bridge CFDictionaryRef)query, &attributes);
    if (status == errSecSuccess && (attributes == NULL || CFGetTypeID(attributes) != CFDictionaryGetTypeID())) {
        status = errSecDecode;
    }
    if (attributes != NULL) {
        CFRelease(attributes);
    }
    return status;
}

static OSStatus keychain_operation(ArcaKeychainOperation operation, const char *group, const char *account,
                                   const uint8_t *input, uint8_t *output) {
    @autoreleasepool {
        if (@available(macOS 10.15, *)) {
            NSString *accessGroup = [NSString stringWithUTF8String:group];
            NSString *item = account == NULL ? nil : [NSString stringWithUTF8String:account];
            if (accessGroup == nil || (item == nil && operation != ArcaKeychainDeleteAll
                && operation != ArcaKeychainProbe && operation != ArcaKeychainBiometryAvailable)) {
                return errSecParam;
            }
            LAContext *context = [[LAContext alloc] init];
            if (context == nil) {
                return errSecNotAvailable;
            }
            context.interactionNotAllowed = operation != ArcaKeychainRead;
            context.touchIDAuthenticationAllowableReuseDuration = 0;
            if (operation == ArcaKeychainBiometryAvailable) {
                // Availability only. Credential authorization always happens in SecItemCopyMatching.
                return [context canEvaluatePolicy:LAPolicyDeviceOwnerAuthenticationWithBiometrics error:NULL]
                    && context.biometryType == LABiometryTypeTouchID ? errSecSuccess : errSecNotAvailable;
            }
            if (operation == ArcaKeychainRead) {
                context.localizedReason = NSLocalizedString(@"unlock your vault", @"Touch ID prompt reason");
            }
            NSMutableDictionary *query = item_query(accessGroup, item, context);
            switch (operation) {
                case ArcaKeychainAdd:
                    return add_credential(query, input);
                case ArcaKeychainInspect:
                    return inspect_item(query);
                case ArcaKeychainRead:
                    return copy_credential(query, output);
                case ArcaKeychainDelete:
                case ArcaKeychainDeleteAll:
                    return SecItemDelete((__bridge CFDictionaryRef)query);
                case ArcaKeychainProbe: {
                    // A read can hide missing group access. An add verifies that the OS grants it.
                    query[(__bridge id)kSecAttrAccount] = probeAccount;
                    OSStatus status = SecItemDelete((__bridge CFDictionaryRef)query);
                    if (status != errSecSuccess && status != errSecItemNotFound) {
                        return status;
                    }
                    const uint8_t marker = 0;
                    query[(__bridge id)kSecAttrAccessible] = (__bridge id)kSecAttrAccessibleWhenPasscodeSetThisDeviceOnly;
                    query[(__bridge id)kSecValueData] = [NSData dataWithBytes:&marker length:sizeof(marker)];
                    status = SecItemAdd((__bridge CFDictionaryRef)query, NULL);
                    if (status != errSecSuccess) {
                        return status;
                    }
                    [query removeObjectForKey:(__bridge id)kSecValueData];
                    [query removeObjectForKey:(__bridge id)kSecAttrAccessible];
                    return SecItemDelete((__bridge CFDictionaryRef)query);
                }
                case ArcaKeychainBiometryAvailable:
                    break;
            }
        }
        return errSecNotAvailable;
    }
}

OSStatus arca_touch_id_keychain(ArcaKeychainOperation operation, const char *group, const char *account,
                              const uint8_t *input, uint8_t *output) {
    OSStatus status = keychain_operation(operation, group, account, input, output);
    if ((operation == ArcaKeychainDeleteAll || operation == ArcaKeychainDelete)
        && status != errSecSuccess && status != errSecItemNotFound) {
        os_log_error(OS_LOG_DEFAULT, "Arca could not remove Touch ID Keychain items (OSStatus %{public}d).", status);
    }
    return status;
}

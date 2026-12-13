---
status: accepted
date: 2026-12-09
decision-makers: ["akei9"]
related: ["#337", "#269"]
---

# ADR-0018: Touch ID quick unlock for macOS

## Status History

- 2026-12-09 - proposed for maintainer review in [#337](https://github.com/akei9/arca/issues/337).
- 2026-12-09 - accepted by maintainer approval of the [reviewed ADR](https://github.com/akei9/arca/blob/8f6401c28202f0f155f57ba5b9df4790ee367532/docs/adr/0018-macos-touch-id-quick-unlock.md) for [#359](https://github.com/akei9/arca/pull/359).

## Context

Desktop currently clears the unlocked vault and master passphrase on lock.
[ADR-0016](0016-local-quick-unlock-credential.md) defines a session-only
credential and reserves the desktop grant for a macOS review.
[ADR-0017](0017-persistent-quick-unlock.md) approves a separate persistent design
for iOS. The desktop request covers re-entry after routine lock, including the
default 15-minute inactivity lock.

## Prerequisites

### Desktop session and capability contract

The Tauri `SessionState` owns the passphrase and entries, desktop commands call
`vault-core` directly, and only the generator uses `ClientKind::DesktopApp`.
`MobileVaultSession` implements quick unlock against mobile document registration
and coordinated writes.

Add `vault_api::desktop_session::DesktopVaultSession` to own desktop authentication,
unlocked vault state, capability checks, and lock transitions. Route Tauri vault
commands through that session and extract shared quick-unlock state and credential
handling from the mobile implementation while keeping the platform-specific write
and document adapters separate. Use the reviewed in-memory sealing primitive in
`vault-core`. Construct the session in native Rust and keep credential operations
behind it. The webview can request enrollment, revocation, or unlock and receives
only status from the biometric flow.

Introduce `ClientKind::MacosDesktopApp` (`macosDesktopApp`) with the `DesktopApp`
grants plus `QuickUnlock`. Rust selects `MacosDesktopApp` only after the runtime
signature and entitlement gate passes on macOS. Rust selects `DesktopApp` on
other platforms and whenever the gate fails, including in unsigned builds. Profile
selection uses native runtime evidence alone. Reserve `PersistentQuickUnlock` for
clients already authorized for it.
Enforce issuance, routine lock for quick unlock, redemption, and revocation as
Rust capability checks under [Constitution C5](../CONSTITUTION.md). For the
contract change under [Constitution C9](../CONSTITUTION.md), increment
`CLIENT_PROTOCOL_VERSION`, update
`packages/vault-api/tests/fixtures/client_capabilities.json`, update the capability
table in `packages/vault-api/src/lib.rs`, and regenerate affected contract fixtures.
Cover denial for profiles without each grant and migration or refusal for clients
using an incompatible protocol version.

### Native lock enforcement

Desktop inactivity currently depends on a `setTimeout` in `App.svelte`. Rust records
`last_active` without enforcing it, and `update_settings` does not validate
`auto_lock_timeout_minutes`. Move enforcement into the Rust session. Validate the
timeout on settings load and update, including the supported numeric range and
the explicit **never** setting. On macOS, refresh inactivity only for native
user input delivered to Arca's own windows through an app-local `NSEvent` monitor.
Use no global monitor and request no Input Monitoring permission. IPC calls,
including webview polling and scripted activity, leave the inactivity timestamp
unchanged. Enforce inactivity with a Rust-owned timer and checks before serving
vault commands. Use the same enforcement points and wake to check the separate
quick-unlock deadline. The UI can request locking and display session status.
Rust decides whether the result retains quick-unlock eligibility or requires full
reauthentication.

Observe `NSWorkspace.willSleepNotification`, `screensDidSleepNotification`, and
`sessionDidResignActiveNotification` in the native adapter. Observe the distributed
`com.apple.screenIsLocked` notification for Lock Screen with the display still on.
Treat that undocumented notification as an additional lock signal and qualify it on
supported macOS versions. Fully lock an enrolled vault if the native adapter
cannot establish that the login session is active and unlocked. Disable Touch ID
on systems where the required lifecycle signals cannot be verified. Restoring an
active session can make the unlock control available again. A wake or resume
event cannot unlock the vault or complete a pending authentication.

### Suspend-aware deadline clock

The shared mobile `QuickUnlockWindow` uses `std::time::Instant` and wall time.
Rust documents `CLOCK_UPTIME_RAW` for `Instant` on Darwin. That clock excludes
sleep. Use a Rust-owned monotonic clock backed by `mach_continuous_time` on macOS
for the desktop deadline. Keep wall time as a secondary bound. Retire enrollment
if either deadline expires, a clock read fails, or a sample moves backwards. Compare
wall samples with the greatest value observed during this enrollment so a rollback
after a partial advance can fail closed. Wall time can only shorten the window.
Even a small backward correction after wake retires enrollment. Exercise both
clocks in tests and verify elapsed sleep on a Mac.

### Keychain signing and provisioning

Add a macOS entitlements file wired through Tauri bundle configuration. Declare
one app-specific `keychain-access-groups` value for `dev.akei9.arca` using its
registered App ID prefix. Obtain a matching Developer ID distribution provisioning
profile authorizing that group. Embed it at `Contents/embedded.provisionprofile`
before the final sign and notarization steps. Update the release workflow to
require and verify the profile for a Touch ID-capable release. The current workflow
can build unsigned artifacts when signing secrets are absent. Those builds can
continue to offer passphrase unlock.

At runtime, verify the running app's code signature against the expected bundle
identifier, team, and Developer ID Application signing requirement. Verify the
app-specific entitlement on the signed process and require the OS to accept access
to that group. Unsigned, ad-hoc, development-signed, and development builds always
report Touch ID unavailable. A release build setting alone grants no access.
Missing, invalid, or mismatched signing or provisioning also yields unavailable.

### Trusted webview and Content Security Policy

The prompt flow trusts the app's bundled webview to request Touch ID in response
to a user action. Rust receives the request through IPC and cannot distinguish a
click from a scripted invocation. Explicit prompting is a UI policy. The Keychain
item's access control enforces biometric authorization.

The desktop Tauri configuration currently sets `security.csp` to `null`.
Require a restrictive CSP in the packaged app before enabling Touch ID. Allow
only the app resources and IPC destinations required by the release build and
keep development exceptions in development configuration. Verify the policy in
a packaged build. This prerequisite is tracked in
[#362](https://github.com/akei9/arca/issues/362).

### Committed vault identity and digest

The current `vault_core::save_vault` returns no commit binding. The desktop
prerequisite is a save operation that returns one, tracked separately in
[#361](https://github.com/akei9/arca/issues/361).

Serialize with `save_vault_bytes` and calculate the digest from the exact encrypted
bytes passed to the writer. Stage them in an exclusively created, randomly named
file in the destination directory. Sync the file before atomic rename and sync
the parent directory after rename. Read `(st_dev, st_ino)` from the committed path
after rename and verify it identifies the staged file. Return that identity and
digest only for a verified commit.

Immediately before rename, compare the destination file's identity and encrypted
digest with the session's last committed snapshot. Surface a mismatch as a save
conflict and retire enrollment. There is a residual check-to-rename race with
uncoordinated external writers. The pre-save comparison reduces that race window.
If the commit or its binding is uncertain, retire enrollment and distinguish that
result from a failed write before rename. Preserve an already committed save even
when its Touch ID binding cannot be advanced.

## Decision

Offer Touch ID as a per-vault opt-in after a successful master-passphrase unlock.
Enroll one vault at a time in the running, signed macOS app. The enrollment expires
eight hours after that passphrase authentication or when the process exits,
whichever comes first. Eight hours supports re-entry over a typical workday. The
release UI offers inactivity timeouts of 1, 5, 15, and 60 minutes and **never**.
Touch ID, saves, and settings changes keep the original deadline.

At expiry, retire enrollment and fully lock a vault opened with Touch ID, even
when inactivity auto-lock is set to **never**. A passphrase-opened vault stays open
according to the normal lock policy, with Touch ID unavailable until fresh
passphrase authentication and enrollment. KDBX format and passphrase-based read
and write behavior remain as defined by the canonical vault contract.

## Credential Storage and Prompts

Keep the sealed passphrase record and enrollment binding in Rust memory. Store
the opaque wrapping credential under its enrollment ID in the app's approved
Keychain group. Use `kSecUseDataProtectionKeychain = true` and set
`kSecAttrAccessGroup` explicitly on every add, query, and delete, including
eligibility checks and stale-item cleanup. Store with `kSecAttrSynchronizable = false`.
Create the item's access control with `kSecAttrAccessibleWhenPasscodeSetThisDeviceOnly`
and `biometryCurrentSet` alone.
Device passcode and Apple Watch must be ineligible to release the item. Activate
enrollment only after protected storage succeeds. If the required protection is
unavailable, offer the passphrase flow.

Check eligibility with attributes-only Keychain queries and
`LAContext.interactionNotAllowed = true`. If macOS reports that interaction is
required for the attributes of an enrolled item, Arca may offer the Touch ID
button. The UI requests a Touch ID prompt only after an explicit user action.
Launch, window focus, and wake may refresh availability without prompting. Use
a fixed localized verb phrase such as “unlock your vault”. macOS supplies the app
name and the surrounding text. Keep the reason independent of vault names,
paths, and other file-controlled data.

For each attempt, create a fresh `LAContext` with
`touchIDAuthenticationAllowableReuseDuration = 0`. Authorization to redeem comes
from successful credential retrieval via `SecItemCopyMatching` under the item's
access control. An `evaluatePolicy` result is insufficient and must never serve
as a separate boolean gate for retrieval. Use a short-lived zeroizing Rust buffer
for the controlled copy and release the native result promptly. Keep keys,
passphrases, credential bytes, and decrypted contents out of the webview biometric
flow, preferences, logs, and diagnostics.

Require a native single-instance guard scoped to the macOS user and release app
identity. Hold it for the process lifetime, including cleanup. Only the guard
owner can enroll, redeem, revoke, or reconcile items in the app's Keychain
namespace. A second launch, including `open -n`, must leave the owner's items alone.
After acquiring the guard, reconcile stale app-owned items without reading secrets
or prompting. Retire the Rust record before deleting the Keychain item and report
cleanup failures without retaining usable enrollment.

## Vault Binding and Lifecycle

A desktop document registration is a Rust-owned, in-memory identifier for the
selected vault and its canonical filesystem path. A normal Arca save preserves the
registration and advances the committed file identity and digest. Selecting a
different vault, forgetting the selected vault, or exiting Arca discards the
registration. The webview supplies no registration identifier for redemption.

- Bind enrollment to the selected document registration, canonical path,
  file identity and digest of committed encrypted bytes. After the native prompt,
  redeem against a fresh snapshot and verify its digest against the same bytes
  used for KDBX authentication. Fail closed if
  filesystem identity cannot be established or the vault has moved, been
  replaced, or changed outside the current Arca session.
- Advance the binding only from a verified Arca save. Failed or ambiguous commits,
  passphrase or KDF changes, and pending writes at lock retire enrollment.
- Inactivity and ordinary **Lock Vault** clear unlocked data and may retain
  eligible re-entry. For a vault with active Touch ID enrollment, system sleep,
  screen sleep, Lock Screen, and session switch-out trigger immediate routine lock
  and cancel pending redemption. Arca can offer fresh Touch ID after the same login
  session is active and unlocked, within the original deadline. A passphrase-only
  vault continues to lock only under its normal policy. If it has an inactivity
  timeout, enforce any elapsed expiry on wake. With inactivity set to **never**,
  these events leave a passphrase-only vault open.
- **Require Master Passphrase**, disabling Touch ID, switching vaults, removing
  the selected vault, expiry, logout, and detected enrollment invalidation retire
  the credential. A new opt-in requires current passphrase authentication. Offer
  passphrase unlock when Touch ID is unavailable, cancelled, or locked out. Transient
  cancellation may leave a valid enrollment available for a later explicit retry.
- Check the current enrollment and session generation before and after the native
  prompt and before publishing unlocked state. Lock, revocation, sleep, or a new
  selection must win over an in-flight prompt. Failure to unlock leaves the vault
  sealed and the passphrase field available.

## Threat Model and Limits

- The binding confines a credential to the enrolled vault and the last committed
  snapshot, even if a different vault uses the same master passphrase. A Keychain
  item extracted without its live Rust record cannot unlock the vault.
- The sealed record extends the encrypted passphrase's in-memory lifetime after
  lock for up to the remainder of the eight-hour authentication window. A process
  compromise that obtains both the live record and its wrapping credential can
  recover the passphrase. Same-user malware with Accessibility control, screen
  recording, keylogging, or control of the Arca process is out of scope.
- The `CFData` returned by `SecItemCopyMatching` is immutable and Arca cannot
  zeroize its backing storage. Arca releases it promptly and zeroizes only the
  buffers it controls. The app makes no claim to erase framework-managed copies.
- The filesystem checks rely on the identity and bytes that macOS exposes. A
  concurrent external writer can race the final pre-save check and atomic rename.
  The continuous clock bounds elapsed time even if wall time is adjusted. These
  controls assume a trusted OS and code-signing infrastructure.

## Verification Before Release

- Automate password-first enrollment, capability denial, protocol incompatibility,
  fail-closed storage and write errors, routine versus full lock, cross-vault and
  replacement rejection, and races between unlock and revocation or vault switching.
- Verify that native input to Arca's windows refreshes inactivity. Confirm that IPC
  polling, scripted webview activity, and input to other apps leave the timeout intact.
- Test native sleep, screen sleep, Lock Screen, and session switch-out hooks with an
  enrolled unlocked vault and an in-flight prompt. Verify they work with the webview
  inactive and that resume cannot publish the cancelled unlock. Verify that
  passphrase-only vaults still follow their configured inactivity policy.
- Test the suspend-aware deadline through sleep, small post-wake wall-clock
  rollbacks, and read failures.
  Verify that expiry locks a Touch ID-opened vault with auto-lock set to **never**
  and leaves a passphrase-opened vault subject to the normal lock policy.
- Verify signature and entitlement gating on the release-signed artifact and denial
  for unsigned, ad-hoc, developer-signed, development, and wrongly provisioned
  builds. Verify that Rust selects `MacosDesktopApp` only when the gate passes and
  uses `DesktopApp` elsewhere, with passphrase unlock available.
- In a packaged build, verify the CSP blocks unapproved resources and that the
  bundled UI can still make its required IPC calls.
- Verify exact-byte digest and file identity advancement after ordinary Arca
  saves. Test external edit and replacement conflicts, write and sync failures,
  and ambiguous post-rename identity. A failed binding must never arm enrollment.
- On a physical Mac with Touch ID, verify the release-signed build can add, retrieve,
  and delete items in its access group. Check enrollment changes, cancellation,
  biometric lockout, sleep/wake, screen lock, process restart, and stale-item cleanup.
  Verify no prompt on focus or launch and no credential release through a device
  password, Apple Watch, or cached authentication. Verify that a second launch
  leaves the first instance's enrollment intact and that passphrase unlock works on
  unsupported Macs.

## References

- [ADR-0016 on session-only quick unlock](0016-local-quick-unlock-credential.md)
- [Rust `Instant` clock on Darwin](https://doc.rust-lang.org/stable/std/time/struct.Instant.html#underlying-system-calls)
- [Apple `mach_continuous_time`](https://developer.apple.com/documentation/driverkit/mach_continuous_time)
- [Apple `NSWorkspace` notifications](https://developer.apple.com/documentation/appkit/nsworkspace#Responding-to-Environment-Notifications)
- [Apple app-local `NSEvent` monitor](https://developer.apple.com/documentation/appkit/nsevent/addlocalmonitorforevents%28matching%3Ahandler%3A%29)
- [Apple Keychain access with Face ID or Touch ID](https://developer.apple.com/documentation/localauthentication/accessing-keychain-items-with-face-id-or-touch-id)
- [Apple authentication prompt reason](https://developer.apple.com/documentation/localauthentication/lacontext/localizedreason)
- [Apple access control for the current biometric set](https://developer.apple.com/documentation/security/secaccesscontrolcreateflags/biometrycurrentset)
- [Apple TN3137 on macOS Keychains](https://developer.apple.com/documentation/technotes/tn3137-on-mac-keychains)
- [Apple distribution signing and embedded provisioning profiles](https://developer.apple.com/documentation/xcode/creating-distribution-signed-code-for-the-mac#Embed-distribution-provisioning-profiles)

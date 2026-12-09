---
status: proposed
date: 2026-12-09
decision-makers: ["akei9"]
related: ["#337", "#269"]
---

# ADR-0018: Touch ID quick unlock for macOS

## Status History

- 2026-12-09 - proposed for maintainer review in [#337](https://github.com/akei9/arca/issues/337).

## Context

Desktop currently clears the unlocked vault and master passphrase on lock.
[ADR-0016](0016-local-quick-unlock-credential.md) defines a session-only
credential and reserves the desktop grant for a macOS review. [ADR-0017](0017-persistent-quick-unlock.md)
approves a separate persistent design for iOS. The desktop request covers
re-entry after routine lock, including the default 15-minute inactivity lock.

## Proposed Decision

Offer Touch ID as a per-vault opt-in after a successful master-passphrase
unlock. Enroll one vault at a time in the running, signed macOS app. The
enrollment expires eight hours after that passphrase authentication or when
the process exits, whichever happens first. Eight hours supports re-entry
within a workday, including when the existing inactivity timeout is set to
its maximum of four hours. Track elapsed time across sleep. Touch ID, saves,
and changes to the inactivity setting keep the original deadline. At expiry,
retire the enrollment and require the passphrase at the next unlock. The
configured inactivity timeout still governs when an open vault locks.

Use the reviewed session-only sealing primitive in `vault-core` and enforce
issuance, lock, redemption, and revocation rules in `vault-api`. Grant the
session-only quick-unlock capability through a macOS desktop native profile.
Keep the public grants for the existing desktop, browser, autofill, and mobile
profiles as they are today. Construct the macOS session in app-owned Rust;
the webview cannot select its client profile or invoke credential operations
directly. Keep the existing KDBX format and passphrase-based read and write
behavior.

## Credential Storage

Keep the sealed passphrase record and the enrollment binding in Rust memory.
Store the opaque wrapping credential in the macOS data protection Keychain
under the app's signed access group, under an opaque enrollment ID. Use a
device-only, non-synchronizing item with `biometryCurrentSet` access control.
Retrieve the item with a fresh `LAContext` for each re-entry. Confirm on the
distributed signing configuration that a device password, Apple Watch, or
an older biometric authorization cannot release the item. Eligibility checks
must run without prompting. Enrollment becomes active only after protected
storage succeeds.

The native adapter passes the credential to Rust in a short-lived secret
buffer. The webview receives availability, enrollment, and unlock status and
continues to use the normal unlocked vault interface after authentication.
Keep credential bytes, passphrases, keys, and decrypted contents out of the
webview biometric flow, preferences, logs, and diagnostics.

Retire the Rust record before deleting the Keychain item. Report a cleanup
failure without retaining a usable enrollment. Reconcile stale app-owned
items on relaunch without requesting Touch ID or reading their secrets. A
stale item cannot unlock a vault after loss of its process-local record.

## Vault Binding and Lifecycle

- Bind enrollment to the selected document registration, canonical path,
  file identity and digest of committed encrypted bytes. Verify the digest
  against the same snapshot used for KDBX authentication. Fail closed if
  filesystem identity cannot be established or the vault has moved, been
  replaced, or changed outside the current Arca session.
- Advance the binding after a successful Arca save using the actual file
  identity and digest produced by that atomic replacement. A failed or
  ambiguous commit, passphrase or KDF change, or pending write at lock retires
  enrollment. Preserve an already committed save even if enrollment can no
  longer be used.
- Inactivity and ordinary **Lock Vault** clear unlocked data and may retain
  eligible re-entry. Screen lock and system sleep also clear unlocked data
  and cancel any pending redemption. The app can offer fresh Touch ID after
  the same login session returns and only within the original deadline.
- **Require Master Passphrase**, disabling Touch ID, switching vaults,
  removing the selected vault, expiry, logout, and detected enrollment
  invalidation retire the credential. A new opt-in requires current
  passphrase authentication. Use the passphrase flow when Touch ID is
  unavailable, cancelled, or locked out. Transient cancellation may leave a
  valid enrollment available for a later explicit retry.
- Check the current enrollment and session generation before and after the
  native prompt and before publishing unlocked state. Lock, revocation,
  sleep, or a new selection must win over an in-flight prompt. Failure to
  unlock leaves the vault sealed and the passphrase field available.

## Verification Before Release

- Automate password-first enrollment, capability denial for other clients,
  fail-closed storage and write errors, normal saves, routine versus full lock,
  expiry across sleep, cross-vault and file replacement rejection, and races
  between unlock and revocation or vault switching.
- On a physical Mac with Touch ID, verify the release-signed build can add,
  retrieve, and remove items under its own access group. Check enrollment
  changes, cancellation, biometric lockout, sleep/wake, screen lock, process
  restart, stale-item cleanup, and absence of non-biometric credential
  retrieval. Verify passphrase unlock on unsupported Macs and when signing or
  Keychain access is unavailable.

## References

- [ADR-0016 on session-only quick unlock](0016-local-quick-unlock-credential.md)
- [Apple Keychain access with Face ID or Touch ID](https://developer.apple.com/documentation/localauthentication/accessing-keychain-items-with-face-id-or-touch-id)
- [Apple access control for the current biometric set](https://developer.apple.com/documentation/security/secaccesscontrolcreateflags/biometrycurrentset)
- [Apple TN3137 on macOS Keychains](https://developer.apple.com/documentation/technotes/tn3137-on-mac-keychains)

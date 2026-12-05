---
status: accepted
date: 2026-12-03
decision-makers: ["akei9"]
related: ["#269", "akei9/arca-mobile#46", "akei9/arca-mobile#47", "#337"]
---

# ADR-0016: Local quick-unlock credential

## Status History

- 2026-12-03 - proposed for maintainer review in [#269](https://github.com/akei9/arca/issues/269).
- 2026-12-05 - accepted by maintainer approval.

## Context

The mobile Rust session holds the master passphrase in zeroizing memory while
the vault is open so it can write KDBX. Locking drops the passphrase and
decrypted entries. iOS currently caps an unlocked session at ten minutes even
when the user stays active. [ADR-0014](0014-mobile-security-model.md) permits
biometric re-entry within a trusted lifecycle and requires a passphrase when
that lifecycle expires.

## Proposed Decision

Offer opt-in re-entry to one vault in the running full mobile app. The user
enters the master passphrase after a fresh app launch and when the ten-minute
passphrase-authenticated window ends. Within that window, an ordinary app
switch or inactivity lock can offer Face ID. Re-entry and settings changes
never restart the window. This absolute window defines the trusted lifecycle
for re-entry described in ADR-0014.

Rust creates a random 256-bit credential and a separate opaque enrollment ID
after a successful passphrase unlock and explicit opt-in. Creation qualifies
after the first coordinated write commits. The enrollment ID stays stable
through normal saves and re-entry for that vault. On iOS, Keychain holds the
credential under that ID with this-device-only, passcode-required,
current-biometric-set access control. Successful biometric authentication
gates retrieval of the item itself.

`vault-core` uses RustCrypto ChaCha20-Poly1305 to seal the existing master
passphrase in a Rust-only memory record. Each enrollment uses a new credential
and a fresh nonce and seals at most once with that credential. The enrollment
ID is authenticated as associated data. The credential serves as the key for
this record only. The record stays in process memory and the credential leaves
Rust only through the explicit native bridge call. KDBX opens and writes
continue through their existing passphrase, KDF, and encryption paths.

The record binds the enrollment to the registered document handle and the
last committed revision and SHA-256
digest of the encrypted KDBX bytes. The native adapter re-reads the selected
file under document coordination before redeeming. Rust checks the binding
and deadline before unsealing, then authenticates and opens those same bytes
through the current KDBX reader. Rust checks the deadline again before
publishing unlocked state. Native code discards any result that races a
document change, revocation, or lifecycle transition before exposing the session.

A normal save prepares a new digest with the encrypted bytes. Rust advances
the revision and digest together only after the coordinated write commits.
Dirty data and pending writes keep the current fail-closed lock behavior.
A different document handle, changed bytes outside Arca's coordinated write,
detected file replacement, denied access, or changes to the master passphrase
or KDF policy invalidate the enrollment. A byte-identical replacement
presented with the same identity and revision is indistinguishable at this
boundary. The adapter binds the handle to the platform document identity when
available and invalidates the registration when the provider reports replacement.

## Credential Lifecycle

| Event | Result |
| --- | --- |
| Password unlock or committed password-based creation | Start the absolute re-entry window. The user may opt in. |
| Routine inactivity or app-switch lock within the window | Drop unlocked data and retain only the sealed re-entry record and its binding in Rust. |
| Successful re-entry before the deadline | Open the current authenticated KDBX and keep the original deadline. |
| Invalid credential, invalid binding, or failed KDBX authentication | Stay locked, revoke the record, and offer the passphrase flow. |
| Explicit lock, enrollment reset, secure-storage invalidation, protected-data loss, memory warning, document switch, or window expiry | Drop the record and unlocked state. Require the passphrase on return. |
| Disable quick unlock or replace enrollment | Drop the Rust record before removing or replacing the Keychain item. A stale Keychain item cannot restore it. |
| Process exit, OS termination, or device reboot | Lose the in-memory record. Require the passphrase and treat any leftover Keychain item as stale. |

The native adapter must enforce the existing suspend-aware deadline, and the
Rust session must independently reject expired enrollment. Keep the existing
full-clearing lock as the default. Add an explicit routine-lock operation for
an opted-in session and a distinct locked state that can accept a fresh
coordinated document snapshot. Preserve the active registration across that
operation so redemption can use the same opaque document identity. At the
deadline, both a pending biometric operation and an unlocked session expire.

## Shared Boundary

- `vault-core` owns the memory record, AEAD, encrypted-file digest, and
  zeroizing secret storage. It returns stable errors and exposes neither the
  passphrase nor decrypted contents to the native adapter through this feature.
- `vault-api` owns enrollment, redemption, revocation, and state transitions.
  Add a dedicated secret-bearing capability for full mobile app sessions and
  update the capability fixtures. Browser and autofill clients remain
  ineligible. Granting it to desktop requires the macOS review in
  [#337](https://github.com/akei9/arca/issues/337).
- `arca-mobile-ffi` forwards the narrow operations and transports the opaque
  credential only during issue and redeem. Use a fixed-size secret in Rust
  with redacted `Debug` and `Display`, no generic serialization, and zeroizing
  buffers. Native code limits the lifetime of copies made by UniFFI and
  Keychain. The enrollment ID can be used as the Keychain item identifier.

## Threat Model and Limits

- A copied KDBX, a backup, or an extracted Keychain item alone cannot restore
  the re-entry record. The app writes neither the record nor the KDBX
  passphrase to durable app storage.
- The biometric trust boundary is the OS access-control policy. A compromised
  process during password handling, or an attacker who obtains both the live
  sealed record and its credential, can defeat this boundary.
- Revocation destroys local re-entry material. Password changes remain the
  way to invalidate an already disclosed master passphrase. No release claim
  should imply that this design erases memory outside the app's control.

## Verification Before Release

- Test password-first issuance, denial before create commit, denial for each
  ineligible client, re-entry after a routine lock, normal save and reopen,
  and rejection of expiry, wrong credential, copied or replaced vault,
  re-keyed file, and revoked or stale enrollment.
- Test commit failure, coordinated file changes, simultaneous lock or
  revocation during re-entry, and clean fallback to normal passphrase unlock.
- Verify redaction, zeroization, and reproducible UniFFI bindings. Validate
  biometric access control, device sleep, cold launch, enrollment changes,
  and stale Keychain cleanup on a physical iPhone through the
  [Face ID integration issue](https://github.com/akei9/arca-mobile/issues/46).

## References

- [ADR-0004 on secret lifetime](0004-secret-lifetime.md)
- [ADR-0014 on mobile security](0014-mobile-security-model.md)
- [Apple Keychain access with Face ID or Touch ID](https://developer.apple.com/documentation/localauthentication/accessing-keychain-items-with-face-id-or-touch-id)
- [Apple Keychain access for the current biometric set](https://developer.apple.com/documentation/security/secaccesscontrolcreateflags/biometrycurrentset)
- [Apple device-only Keychain accessibility with a passcode](https://developer.apple.com/documentation/security/ksecattraccessiblewhenpasscodesetthisdeviceonly)
- [KeePass KDBX file format](https://keepass.info/help/kb/kdbx.html)
- [RustCrypto ChaCha20-Poly1305](https://docs.rs/chacha20poly1305/latest/chacha20poly1305/)
- [RFC 8439](https://www.rfc-editor.org/rfc/rfc8439)

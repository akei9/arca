---
status: accepted
date: 2026-12-05
decision-makers: ["akei9"]
related: ["#344", "akei9/arca-mobile#47", "akei9/arca-mobile#63", "akei9/arca-mobile#40"]
---

# ADR-0017: Persistent quick unlock for iOS

## Status History

- 2026-12-05 - proposed for security review in [#344](https://github.com/akei9/arca/issues/344).
- 2026-12-05 21:34 UTC - `akei9` approved the proposed storage design in the
  implementation discussion before the first durable implementation commit at
  21:43 UTC. The approval covered the Rust-sealed passphrase record in app
  storage excluded from backup, its device-only Face ID-protected wrapping
  credential, and the separate Keychain enrollment and revision metadata in
  the proposal. Human review of the implementation is tracked separately.
  [Proposed ADR](https://github.com/akei9/arca/blob/dc4f775/docs/adr/0017-persistent-quick-unlock.md) ·
  [Implementation PR](https://github.com/akei9/arca/pull/345)

## Context

[ADR-0016](0016-local-quick-unlock-credential.md) makes Face ID re-entry
available for one running session. After process exit, the Keychain item has
no matching Rust record. [Mobile #47](https://github.com/akei9/arca-mobile/issues/47)
needs an enrolled vault to reopen after an app restart on the same device.
That requires an approved change to where the sealed Rust record can live and
how the vault and reauthentication deadline are verified on a cold launch.

Current KDBX open and save operations both take the master passphrase. The
proposal preserves that KDBX contract and adds a device-local way for Rust to
recover the passphrase for one enrolled vault. The review decision is whether
to accept a durable encrypted copy of the passphrase under the controls below.

## Proposed Decision

Add an opt-in mode for one selected vault in the full iOS app. Enroll after a
successful master-passphrase unlock or the first committed password-based
creation. Obtain fresh consent for the persistent mode. Existing session-only
enrollment stays subject to ADR-0016. Issuing a persistent enrollment replaces
any session-only enrollment in Rust. Session-only issuance is unavailable
while a persistent enrollment is active for the vault. For an app-scoped
vault, the iOS adapter reads the current Keychain selection for each request
and confirms absence of a persistent enrollment for the selected document
handle. Rust requires that confirmation to match the unlocked document, even
after a lock and full passphrase unlock. An unreadable selection prevents
session-only issuance for app-scoped vaults.

Rust seals the passphrase with the existing reviewed AEAD and a fresh random
wrapping credential for each enrollment. The sealed record uses a versioned
private representation and authenticates its opaque enrollment ID. Persist the
sealed record in protected, app-private storage excluded from backup. Keychain
stores the wrapping credential under the enrollment ID. The item is
device-only, passcode-required, and restricted to the current biometric set.
Each redemption retrieves the item through its biometric access control.
Plaintext passphrases, vault keys, and decrypted contents stay out of durable
storage. The sealed record is local auxiliary data outside the KDBX file.

A separate device-only Keychain item holds the current enrollment metadata
under the app's Keychain access group. It records the enrollment ID, the digest
of the sealed record, the opaque document registration, the last committed KDBX
revision and encrypted-byte digest, and the full-authentication timestamp.
This item contains only metadata. Arca reads it fresh on redemption and treats
it as the current reference for both document and enrollment state. This lets
Arca reject a replay of an old sealed record or KDBX revision even when they
are restored together and the current Keychain metadata is intact. Swift
persists the Rust representation as opaque bytes. Rust validates the binding
and reauthentication policy before unsealing and zeroizes secret buffers.

## Document Binding and Writes

- Bind enrollment to the original document registration and the last committed
  encrypted bytes. Resolve the saved platform grant at re-entry and re-read
  the file under document coordination. Require the registered grant and
  current revision and digest to match before redemption.
- Apple's `fileResourceIdentifierKey` is useful while comparing resources in
  the running system. It can change across system restarts. Qualify bookmark
  and document-provider behavior on a physical device before enabling durable
  redemption for that provider. The initial implementation is limited to
  app-scoped storage with a restorable registration and verified filesystem
  identity. A stale, unverifiable, or mismatched grant
  requires the master passphrase. An explicit selection of another vault
  retires the previous enrollment before installing the new registration.
  Removing the saved document grant also retires the enrollment.
- Before arming enrollment, initialize its device-only Keychain clock item
  under the enrollment ID using `IssuedPersistentQuickUnlock.clock_floor_milliseconds`.
  Arm enrollment by committing the current metadata last. Before a coordinated
  vault replacement, invalidate the old committed metadata. Commit the new
  revision and enrollment metadata only after the encrypted write succeeds.
  An interrupted update or mismatched revision requires the passphrase. When a
  vault save succeeds and enrollment metadata fails, report the successful
  save and require passphrase reauthentication to re-enable Face ID.
- Require a new passphrase unlock for a revoked enrollment, an invalid record,
  detected external replacement, re-keying, changed KDF policy, or loss of the
  document grant. Retire the current metadata before removing the protected
  item and sealed record. If invalidation fails, report the storage error and
  stop the save or transition that could leave the older enrollment usable.

## Reauthentication Policy

For #47, start a proposed 30-day window at the last successful master-passphrase
unlock or the first committed password-based creation. Face ID re-entry and app
restarts keep that timestamp. Rust checks the window before using the protected
credential and before publishing the unlocked session. Require the passphrase
for missing, malformed, future-dated, or detectably rolled-back time state.
The iOS adapter stores the greatest accepted reading in a device-only Keychain
clock item keyed by enrollment ID. Rust requires the adapter
to commit that reading before authorizing access, including while a restore
is staged or the vault is dirty. This clock item stays available during the
coordinated save that temporarily retires the document metadata. A missing
or unwritable item seals the session. In the running process, Swift supplies
readings from `ContinuousClock` and Rust enforces the suspend-aware deadline.
Rust anchors it to the last full passphrase authentication or, on a cold launch,
to the remaining time at the first eligibility check. Direct restore without an
eligibility check initializes the deadline before using the protected credential.
Later checks can shorten the deadline. Routine locks, Face ID re-entry, and
replacement Rust session objects share the original process deadline. Rust
checks the deadline during eligibility inspection, staging, vault access, and
enrollment metadata updates. Inspection validates the selected enrollment ID
and document handle before it can request retirement. Rust retires an
enrollment once either deadline is known to have expired, including when a
wall-clock rollback accompanies elapsed expiry or a clock write fails. A save
still succeeds if the vault file was already committed. The adapter removes
both the clock item and the sealed record. Losing either one
requires the passphrase on subsequent launches. The app preserves the user's
consent so it can issue a fresh enrollment after passphrase authentication.
The process deadline stays in memory. The Keychain wall-clock floor remains
the reference across process launches.

The inactivity timer and limit on retaining unlocked contents apply to every
unlocked session, including sessions opened with Face ID. A routine lock drops
unlocked contents and preserves an eligible enrollment. An explicit
**Require master passphrase** action retires enrollment. Protected-data loss
and memory pressure immediately drop unlocked state and cancel in-flight
authentication. Re-entry requires the device to be unlocked and the Keychain
item to pass its current Face ID policy.

User-selectable intervals and an option with no scheduled passphrase check
are under review in [mobile #63](https://github.com/akei9/arca-mobile/issues/63).
Vault switching, credential revocation, and device-security events still
force a passphrase under any approved timing policy.

## Security Tradeoff

A device-bound enrollment can restore the vault for longer after a password
unlock. An attacker who obtains both the wrapping credential and the sealed
record can recover the passphrase, including a passphrase reused for another
vault. The trust assumptions include iOS Keychain access control, the app's
Keychain isolation, the current Keychain metadata, and the document provider's
identity evidence. If a replacement is presented with identical bytes and
identical grant evidence, that boundary cannot distinguish it from the
original. Offline clock checks detect anomalies relative to recorded state.
They cannot establish a trusted date on a compromised device or detect a
rollback of both trusted stores. If both durable invalidation operations fail,
the running process stays sealed and a later launch has only the last committed
state for evaluating the enrollment.

## Verification Before Release

- Test enrollment after password authentication, denial for ineligible clients,
  migration from session-only mode, cold relaunch, and eligible re-entry after
  normal coordinated saves.
- Test explicit vault switching, replacement, re-keying, revoked and replayed
  records, missing Keychain items, and interruption at each write and
  revocation step. Verify password fallback and accurate save results.
- Test deadline boundaries, forward and backward clock changes, and Face ID
  results arriving after expiry, backgrounding, or a switch or revocation.
- Verify redaction and zeroization, Rust contract fixtures, and reproducible
  UniFFI bindings. Qualify Face ID, provider identity, passcode removal,
  biometric enrollment changes, and device restart on a physical iPhone
  through [mobile #40](https://github.com/akei9/arca-mobile/issues/40).

## References

- [ADR-0014 on mobile security](0014-mobile-security-model.md)
- [ADR-0016 on session-only quick unlock](0016-local-quick-unlock-credential.md)
- [Apple Keychain access for the current biometric set](https://developer.apple.com/documentation/security/secaccesscontrolcreateflags/biometrycurrentset)
- [Apple device-only Keychain accessibility with a passcode](https://developer.apple.com/documentation/security/ksecattraccessiblewhenpasscodesetthisdeviceonly)
- [Apple file resource identifier lifetime](https://developer.apple.com/documentation/foundation/urlresourcekey/fileresourceidentifierkey)
- [Swift suspend-aware ContinuousClock](https://developer.apple.com/documentation/swift/continuousclock)

# Arca Release Checklist

This checklist is for the first local-first desktop releases. Arca handles
passwords and vault files, so release work should favor repeatability, explicit
limitations, and human review over speed.

## Supported Targets

For v0.1/v0.2 desktop releases, the supported target is:

- macOS on Apple Silicon (`aarch64-apple-darwin`)

Other targets remain unverified until they have a maintainer-owned build and
smoke-test path:

- macOS on Intel (`x86_64-apple-darwin`)
- Windows
- Linux

The Tauri configuration builds both the macOS `.app` bundle and a `.dmg` for
distribution. The release workflow uploads the signed, notarized `.dmg`.

## Required Checks

Run these before creating a release candidate:

```sh
pnpm typecheck
pnpm build
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
pnpm --filter @arca/desktop tauri build
```

If a change only touches documentation, record which checks were intentionally
skipped in the PR or release notes.

## Desktop Smoke Test

Use a disposable test vault. Never use or attach a real personal vault during
release testing.

1. Launch the built app from `target/release/bundle/macos/Arca.app`.
2. Create a new local vault with a non-secret test master password.
3. Add an entry with title, username, password, URL, notes, category, and tags.
4. Lock and unlock the vault.
5. Quit and relaunch the app, then reopen the same vault.
6. Confirm the entry persisted and the password remains masked until explicitly revealed.
7. Edit the entry and confirm the updated fields persist after another relaunch.
8. Delete the entry and confirm it remains deleted after another relaunch.
9. Generate a password, copy it, and confirm clipboard clearing follows the configured setting.
10. Confirm auto-lock follows the configured inactivity timeout.
11. Change the theme and the revision limit, relaunch the app, and confirm it kept both.
12. Confirm audit findings do not passively reveal plaintext passwords.

## Vault Files

Arca stores vault data in local vault files selected by the user. The path
autocomplete treats `.arca` and `.kdbx` files as vault candidates.

Expectations:

- Vault files are local files; Arca does not provide remote sync in v0.1/v0.2.
- Users are responsible for backups.
- Vault files should not be committed, attached to public issues, or shared in logs.
- Test fixtures must use non-secret fixture passwords and non-real vault contents.
- Opening a vault requires the correct master password.

Troubleshooting:

- `Invalid master password`: confirm the selected file and password match.
- Missing file: confirm the path still exists and the app has permission to read it.
- Corrupt or unsupported file: keep a backup copy and do not overwrite the original while debugging.
- Permission errors: move the test vault to a user-writable directory and retry.

## macOS Signing And Notarization

Current decision for v0.1/v0.2 internal testing:

- Local release-candidate builds may be unsigned.
- Unsigned builds are for maintainer smoke testing only.
- Do not present unsigned builds as public production releases.

Before a public macOS release:

- Configure Developer ID signing.
- Configure notarization credentials in the release environment.
- Verify Gatekeeper behavior on a clean macOS account or machine.
- Document the exact signing and notarization commands or CI workflow.

DMG packaging is enabled: `bundle.targets` includes `"dmg"` and the release
workflow uploads the signed, notarized `.dmg`.

### Activating signing and notarization

The `Release Build` workflow (`.github/workflows/release.yml`) already contains
the signing and notarization steps. Its `macos` job runs in the `release`
GitHub environment, so the secrets below live on that environment (Settings ->
Environments -> release), not at repository level. The steps stay inert
(unsigned build, no error) until the secrets are configured, at which point
they activate automatically:

| Secret | Value |
| --- | --- |
| `APPLE_CERTIFICATE` | Base64 of the exported **Developer ID Application** certificate (`.p12`). |
| `APPLE_CERTIFICATE_PASSWORD` | Password used when exporting the `.p12`. |
| `KEYCHAIN_PASSWORD` | Any strong string; used only for the ephemeral CI keychain. |
| `APPLE_SIGNING_IDENTITY` | The identity name, e.g. `Developer ID Application: Your Name (TEAMID)`. |
| `APPLE_ID` | Apple ID email used for notarization. |
| `APPLE_PASSWORD` | App-specific password for that Apple ID (or use an App Store Connect API key instead). |
| `APPLE_TEAM_ID` | Your 10-character Apple Developer Team ID. |

The build produces a signed, notarized `.dmg` (`bundle.targets` includes
`"dmg"`), which the workflow uploads as the release artifact.

Finally, verify Gatekeeper on a clean macOS account, and only then publish the
release.

### Preparing Touch ID provisioning

To package the macOS Keychain adapter with its restricted entitlement, add
`APPLE_TOUCH_ID_PROVISIONING_PROFILE` to the same release environment. Its value
is the base64-encoded Developer ID distribution provisioning profile for the
explicit `dev.akei9.arca` App ID on the Arca release team. The profile must
authorize the current Developer ID Application certificate and the app's Keychain
access group. The build derives the app-specific group from the registered App ID
prefix, embeds the profile before signing, and verifies the finished bundle's
signature, certificate, and entitlements. Without the profile, the workflow
continues to produce the regular passphrase build.

The signed app makes Touch ID available only after the native Keychain and
lifecycle checks succeed. Before distributing a Touch ID-capable build, complete
the signed-device checks in [ADR-0018](docs/adr/0018-macos-touch-id-quick-unlock.md)
on a physical Mac using the same profile and signing identity as the release.

## Current Build Verification

Last verified via the release workflow (tag `v0.1.0-rc.4`, 2026-08-22):

- Runner: GitHub Actions `macos-14`, Apple Silicon (`aarch64-apple-darwin`)
- Build: `pnpm --filter @arca/desktop tauri build`, then notarize and staple the DMG
- Signing: Developer ID Application certificate (team `UC6V9T73H7`), hardened runtime
- Notarization: both the `.app` and the `.dmg` report `accepted` /
  `source=Notarized Developer ID` under `spctl`, with a valid stapled ticket
  (`xcrun stapler validate`)

Release artifact:

- `target/release/bundle/dmg/Arca_0.1.0_aarch64.dmg` (signed, notarized, stapled)

Record release build hashes, attached artifacts, and smoke-test notes in the
GitHub release or release PR.

# Architecture Decision Records

Arca ADRs capture architectural choices that affect vault compatibility,
security boundaries, client contracts, or repository governance.

ADRs start as `proposed`. A proposed ADR is a review artifact, not settled
architecture. Once an ADR is accepted, future changes should supersede it with a
new ADR instead of editing the accepted record in place.

## Index

| ADR | Status | Title |
| --- | --- | --- |
| [0001](0001-kdbx4-canonical-on-disk.md) | accepted | KDBX 4 canonical on-disk format |
| [0002](0002-rust-vault-api-is-the-machine-contract.md) | accepted | Rust vault-api is the machine contract |
| [0003](0003-client-capability-matrix.md) | accepted | Client capability matrix |
| [0004](0004-secret-lifetime.md) | accepted | Secret lifetime |
| [0005](0005-versioning-and-migrations.md) | accepted | Versioning and migrations |
| [0006](0006-repo-layout.md) | accepted | Repository layout |
| [0007](0007-extension-boundary.md) | accepted | Browser extension boundary |
| [0008](0008-mobile-uniffi-native-ui.md) | accepted | Mobile UniFFI and native UI |
| [0009](0009-local-first-access-constraints.md) | accepted | Local-first access constraints before sync or new clients |
| [0010](0010-client-repository-governance.md) | accepted | Client repository governance |
| [0011](0011-browser-extension-repo-bootstrap.md) | accepted | Browser extension repository bootstrap |
| [0012](0012-mobile-uniffi-repo-bootstrap.md) | accepted | Mobile UniFFI repository bootstrap |
| [0013](0013-browser-extension-autofill-threat-model.md) | accepted | Browser extension autofill threat model and permissions |
| [0014](0014-mobile-security-model.md) | accepted | Mobile security model for storage, biometrics, and autofill |
| [0015](0015-mobile-mvp-and-store-release.md) | accepted | Mobile MVP scope and store release checklist |
| [0016](0016-local-quick-unlock-credential.md) | accepted | Local quick-unlock credential |
| [0017](0017-persistent-quick-unlock.md) | accepted | Persistent quick unlock for iOS |
| [0018](0018-macos-touch-id-quick-unlock.md) | accepted | Touch ID quick unlock for macOS |
| [0019](0019-breach-alerts.md) | proposed | Breach alerts matched on the device |

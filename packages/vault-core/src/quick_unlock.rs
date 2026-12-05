//! Seals a passphrase for one quick-unlock enrollment.

use core::fmt;

use chacha20poly1305::{aead::AeadInOut, ChaCha20Poly1305, KeyInit, Nonce, Tag};
use rand::{rngs::SysRng, TryRng};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

const PERSISTENT_VERSION: u8 = 1;

#[derive(Clone, Copy)]
enum RecordScope {
    Session,
    PersistentV1,
}

impl RecordScope {
    fn associated_data(self, enrollment_id: &str) -> Vec<u8> {
        match self {
            Self::Session => enrollment_id.as_bytes().to_vec(),
            Self::PersistentV1 => {
                format!("arca:ios:persistent-quick-unlock:1:{enrollment_id}").into_bytes()
            }
        }
    }
}

/// A random wrapping key, scoped to one enrollment. Storage belongs to the platform.
pub struct QuickUnlockCredential(Zeroizing<[u8; 32]>);

impl QuickUnlockCredential {
    pub fn from_bytes(bytes: Vec<u8>) -> Option<Self> {
        let bytes = Zeroizing::new(bytes);
        if bytes.len() != 32 {
            return None;
        }
        let mut key = Zeroizing::new([0; 32]);
        key.copy_from_slice(bytes.as_slice());
        Some(Self(key))
    }

    pub fn expose_secret(&self) -> &[u8; 32] {
        &self.0
    }
}

impl zeroize::ZeroizeOnDrop for QuickUnlockCredential {}

impl fmt::Debug for QuickUnlockCredential {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, formatter)
    }
}

impl fmt::Display for QuickUnlockCredential {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("[quick-unlock credential]")
    }
}

/// An authenticated, non-serializable in-memory record. The wrapping key is external.
pub struct SealedQuickUnlock {
    enrollment_id: String,
    scope: RecordScope,
    nonce: Nonce,
    ciphertext: Zeroizing<Vec<u8>>,
    tag: Tag,
}

impl SealedQuickUnlock {
    pub fn seal(passphrase: &str) -> Option<(Self, QuickUnlockCredential)> {
        Self::seal_in_scope(passphrase, RecordScope::Session)
    }

    fn seal_in_scope(
        passphrase: &str,
        scope: RecordScope,
    ) -> Option<(Self, QuickUnlockCredential)> {
        let mut key = Zeroizing::new([0; 32]);
        SysRng.try_fill_bytes(key.as_mut()).ok()?;
        let mut nonce = Nonce::default();
        SysRng.try_fill_bytes(nonce.as_mut()).ok()?;
        let mut id = [0; 16];
        SysRng.try_fill_bytes(&mut id).ok()?;
        let enrollment_id = uuid::Builder::from_random_bytes(id).into_uuid().to_string();

        let cipher = ChaCha20Poly1305::new_from_slice(key.as_ref()).ok()?;
        let mut ciphertext = Zeroizing::new(passphrase.as_bytes().to_vec());
        let tag = cipher
            .encrypt_inout_detached(
                &nonce,
                &scope.associated_data(&enrollment_id),
                ciphertext.as_mut_slice().into(),
            )
            .ok()?;

        Some((
            Self {
                enrollment_id,
                scope,
                nonce,
                ciphertext,
                tag,
            },
            QuickUnlockCredential(key),
        ))
    }

    pub fn enrollment_id(&self) -> &str {
        &self.enrollment_id
    }

    pub fn unseal(&self, credential: &QuickUnlockCredential) -> Option<Zeroizing<String>> {
        let cipher = ChaCha20Poly1305::new_from_slice(credential.expose_secret()).ok()?;
        let mut bytes = self.ciphertext.clone();
        cipher
            .decrypt_inout_detached(
                &self.nonce,
                &self.scope.associated_data(&self.enrollment_id),
                bytes.as_mut_slice().into(),
                &self.tag,
            )
            .ok()?;

        // The KDBX passphrase API needs an owned UTF-8 string. Erase rejected bytes too.
        match String::from_utf8(std::mem::take(&mut *bytes)) {
            Ok(passphrase) => Some(Zeroizing::new(passphrase)),
            Err(error) => {
                drop(Zeroizing::new(error.into_bytes()));
                None
            }
        }
    }
}

/// A device-local sealed record. The wrapping credential belongs in protected
/// storage, and the ciphertext belongs in the app's backup-excluded storage.
pub struct PersistentQuickUnlockRecord(SealedQuickUnlock);

impl PersistentQuickUnlockRecord {
    pub fn seal(passphrase: &str) -> Option<(Self, QuickUnlockCredential)> {
        SealedQuickUnlock::seal_in_scope(passphrase, RecordScope::PersistentV1)
            .map(|(record, credential)| (Self(record), credential))
    }

    pub fn enrollment_id(&self) -> &str {
        self.0.enrollment_id()
    }

    pub fn into_bytes(self) -> Vec<u8> {
        let Self(record) = self;
        let mut bytes =
            Vec::with_capacity(1 + record.nonce.len() + record.tag.len() + record.ciphertext.len());
        bytes.push(PERSISTENT_VERSION);
        bytes.extend_from_slice(&record.nonce);
        bytes.extend_from_slice(&record.tag);
        bytes.extend_from_slice(&record.ciphertext);
        bytes
    }

    /// Validate the private envelope layout and authenticate it to this enrollment.
    pub fn unseal(
        bytes: &[u8],
        enrollment_id: &str,
        credential: &QuickUnlockCredential,
    ) -> Option<Zeroizing<String>> {
        let (&version, body) = bytes.split_first()?;
        if version != PERSISTENT_VERSION {
            return None;
        }
        let (nonce, body) = body.split_at_checked(Nonce::default().len())?;
        let (tag, ciphertext) = body.split_at_checked(Tag::default().len())?;
        SealedQuickUnlock {
            enrollment_id: enrollment_id.to_owned(),
            scope: RecordScope::PersistentV1,
            nonce: nonce.try_into().ok()?,
            tag: tag.try_into().ok()?,
            ciphertext: Zeroizing::new(ciphertext.to_vec()),
        }
        .unseal(credential)
    }
}

pub fn encrypted_vault_digest(encrypted_vault: &[u8]) -> [u8; 32] {
    Sha256::digest(encrypted_vault).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sealed_passphrase_authenticates_the_record_and_enrollment_id() {
        let fixture = "synthetic sealed record fixture";
        let (mut sealed, credential) = SealedQuickUnlock::seal(fixture).unwrap();
        assert!(sealed
            .unseal(&credential)
            .is_some_and(|value| *value == fixture));
        let prior_id =
            std::mem::replace(&mut sealed.enrollment_id, "another enrollment".to_owned());
        assert!(sealed.unseal(&credential).is_none());
        sealed.enrollment_id = prior_id;
        sealed.ciphertext[0] ^= 1;
        assert!(sealed.unseal(&credential).is_none());
    }

    #[test]
    fn credential_rejects_malformed_transport_and_redacts_formatting() {
        fn assert_zeroize_on_drop<T: zeroize::ZeroizeOnDrop>() {}
        assert_zeroize_on_drop::<QuickUnlockCredential>();
        assert_zeroize_on_drop::<ChaCha20Poly1305>();
        assert!(QuickUnlockCredential::from_bytes(vec![0; 31]).is_none());
        let credential = QuickUnlockCredential::from_bytes(vec![0; 32]).unwrap();
        assert_eq!(
            format!("{credential} {credential:?}"),
            "[quick-unlock credential] [quick-unlock credential]"
        );
    }

    #[test]
    fn persistent_envelope_rejects_tampering_and_session_records() {
        let fixture = rand::random::<u128>().to_string();
        let (durable, credential) = PersistentQuickUnlockRecord::seal(&fixture).unwrap();
        let id = durable.enrollment_id().to_owned();
        let mut bytes = durable.into_bytes();
        assert!(
            PersistentQuickUnlockRecord::unseal(&bytes, &id, &credential)
                .is_some_and(|passphrase| *passphrase == fixture)
        );
        assert!(
            PersistentQuickUnlockRecord::unseal(&bytes, "another enrollment", &credential)
                .is_none()
        );
        assert!(PersistentQuickUnlockRecord::unseal(&bytes[..1], &id, &credential).is_none());
        bytes[0] = 2;
        assert!(PersistentQuickUnlockRecord::unseal(&bytes, &id, &credential).is_none());
        bytes[0] = PERSISTENT_VERSION;
        *bytes.last_mut().unwrap() ^= 1;
        assert!(PersistentQuickUnlockRecord::unseal(&bytes, &id, &credential).is_none());

        let (session_only, credential) = SealedQuickUnlock::seal(&fixture).unwrap();
        let id = session_only.enrollment_id().to_owned();
        let session_bytes = PersistentQuickUnlockRecord(session_only).into_bytes();
        assert!(PersistentQuickUnlockRecord::unseal(&session_bytes, &id, &credential).is_none());
    }
}

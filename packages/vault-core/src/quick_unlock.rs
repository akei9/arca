//! Seals the passphrase for one process-local quick-unlock enrollment.

use core::fmt;

use chacha20poly1305::{aead::AeadInOut, ChaCha20Poly1305, KeyInit, Nonce, Tag};
use rand::{rngs::SysRng, TryRng};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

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
    nonce: Nonce,
    ciphertext: Zeroizing<Vec<u8>>,
    tag: Tag,
}

impl SealedQuickUnlock {
    pub fn seal(passphrase: &str) -> Option<(Self, QuickUnlockCredential)> {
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
                enrollment_id.as_bytes(),
                ciphertext.as_mut_slice().into(),
            )
            .ok()?;

        Some((
            Self {
                enrollment_id,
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
                self.enrollment_id.as_bytes(),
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
}

use core::fmt;

use vault_core::quick_unlock::QuickUnlockCredential as CoreCredential;

/// A secret transported by the native adapter only to and from protected storage.
pub struct QuickUnlockCredential(pub(crate) CoreCredential);

impl QuickUnlockCredential {
    /// Validate the length and erase the incoming transport buffer.
    pub fn from_bytes(bytes: Vec<u8>) -> Option<Self> {
        CoreCredential::from_bytes(bytes).map(Self)
    }

    /// Borrow the wrapping key only for transfer to platform secure storage.
    pub fn expose_secret(&self) -> &[u8; 32] {
        self.0.expose_secret()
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
        fmt::Display::fmt(&self.0, formatter)
    }
}

#[derive(Debug)]
pub struct IssuedQuickUnlock {
    pub enrollment_id: String,
    pub credential: QuickUnlockCredential,
}

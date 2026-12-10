use std::fs::{self, File, Metadata};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

use tempfile::NamedTempFile;

use crate::error::VaultError;
use crate::quick_unlock::encrypted_vault_digest;

/// A checked snapshot of the encrypted file behind a desktop vault path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultFileSnapshot {
    path: PathBuf,
    digest: [u8; 32],
    unix_identity: Option<(u64, u64)>,
    unix_mode: Option<u32>,
}

impl VaultFileSnapshot {
    /// Canonical path recorded during the checked read or commit.
    pub fn canonical_path(&self) -> &Path {
        &self.path
    }

    /// SHA-256 of the encrypted bytes Arca read or committed.
    pub fn digest(&self) -> [u8; 32] {
        self.digest
    }

    /// Device and inode of the snapshot on Unix, where used for vault binding.
    pub fn unix_identity(&self) -> Option<(u64, u64)> {
        self.unix_identity
    }
}

pub(super) fn read_snapshot(path: &Path) -> Result<(Vec<u8>, VaultFileSnapshot), VaultError> {
    let resolved = path.canonicalize()?;
    let at_path = fs::symlink_metadata(&resolved)?;
    if !at_path.is_file() {
        return Err(VaultError::ExternalFileChanged);
    }

    let mut file = File::open(&resolved)?;
    let before = file.metadata()?;
    if !same_version(&at_path, &before)? {
        return Err(VaultError::ExternalFileChanged);
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    let after = file.metadata()?;
    if !same_version(&before, &after)?
        || !same_version(&after, &fs::symlink_metadata(&resolved)?)?
        || resolved != path.canonicalize()?
    {
        return Err(VaultError::ExternalFileChanged);
    }

    let snapshot = VaultFileSnapshot {
        path: resolved,
        digest: encrypted_vault_digest(&bytes),
        unix_identity: unix_identity(&after),
        unix_mode: unix_mode(&after),
    };
    Ok((bytes, snapshot))
}

fn same_version(first: &Metadata, second: &Metadata) -> io::Result<bool> {
    Ok(second.is_file()
        && unix_identity(first) == unix_identity(second)
        && unix_mode(first) == unix_mode(second)
        && first.len() == second.len()
        && first.modified()? == second.modified()?)
}

pub(super) fn commit(
    path: &Path,
    encrypted: &[u8],
    previous: Option<&VaultFileSnapshot>,
) -> Result<VaultFileSnapshot, VaultError> {
    let destination = match previous {
        Some(snapshot) => snapshot.path.clone(),
        None => new_destination(path)?,
    };
    let parent = destination
        .parent()
        .ok_or(ErrorKind::InvalidInput)
        .map_err(io::Error::from)?;
    #[cfg(unix)]
    let directory = File::open(parent)?;
    let mut staged = NamedTempFile::new_in(parent)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = previous
            .and_then(|snapshot| snapshot.unix_mode)
            .unwrap_or(0o600);
        staged
            .as_file()
            .set_permissions(fs::Permissions::from_mode(mode & 0o600))?;
    }
    staged.write_all(encrypted)?;
    staged.as_file().sync_all()?;
    let staged_metadata = staged.as_file().metadata()?;
    let digest = encrypted_vault_digest(encrypted);

    let _committed_file = if let Some(expected) = previous {
        let (_, actual) = read_snapshot(path).map_err(|error| match error {
            VaultError::IoError(ref io_error) if io_error.kind() == ErrorKind::NotFound => {
                VaultError::ExternalFileChanged
            }
            _ => error,
        })?;
        if actual != *expected {
            return Err(VaultError::ExternalFileChanged);
        }
        // A writer that ignores Arca's snapshot check can still race the rename.
        staged.persist(&destination).map_err(|error| error.error)?
    } else {
        staged
            .persist_noclobber(&destination)
            .map_err(|error| error.error)?
    };

    #[cfg(unix)]
    directory
        .sync_all()
        .map_err(|_| VaultError::SaveCommitUncertain)?;
    verify_committed(path, &destination, &staged_metadata, digest)
}

fn verify_committed(
    path: &Path,
    destination: &Path,
    staged_metadata: &Metadata,
    digest: [u8; 32],
) -> Result<VaultFileSnapshot, VaultError> {
    let (_, committed) = read_snapshot(path).map_err(|_| VaultError::SaveCommitUncertain)?;
    if committed.path != destination
        || committed.unix_identity != unix_identity(staged_metadata)
        || committed.unix_mode != unix_mode(staged_metadata)
        || committed.digest != digest
    {
        return Err(VaultError::SaveCommitUncertain);
    }
    Ok(committed)
}

fn new_destination(path: &Path) -> io::Result<PathBuf> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let filename = path
        .file_name()
        .ok_or(ErrorKind::InvalidInput)
        .map_err(io::Error::from)?;
    Ok(parent.canonicalize()?.join(filename))
}

fn unix_identity(metadata: &Metadata) -> Option<(u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some((metadata.dev(), metadata.ino()))
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        None
    }
}

fn unix_mode(metadata: &Metadata) -> Option<u32> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        Some(metadata.permissions().mode() & 0o7777)
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_snapshot_keeps_external_bytes_and_cleans_up_staging() {
        let directory = tempfile::tempdir().expect("create fixture directory");
        let path = directory.path().join("vault.kdbx");
        let original = commit(&path, b"fixture one", None).expect("create fixture");
        fs::write(&path, b"external edit").expect("write external fixture");

        let result = commit(&path, b"Arca edit", Some(&original));

        assert!(matches!(result, Err(VaultError::ExternalFileChanged)));
        assert!(fs::read(&path).is_ok_and(|bytes| bytes == b"external edit"));
        assert_eq!(
            directory.path().read_dir().expect("list fixtures").count(),
            1
        );
    }

    #[cfg(unix)]
    #[test]
    fn byte_identical_replacement_has_a_different_identity() {
        let directory = tempfile::tempdir().expect("create fixture directory");
        let path = directory.path().join("vault.kdbx");
        let replacement_path = directory.path().join("replacement.kdbx");
        let original = commit(&path, b"fixture", None).expect("create original");
        let replacement = commit(&replacement_path, b"fixture", None).expect("create replacement");
        assert_eq!(original.digest(), replacement.digest());
        assert_ne!(original.unix_identity(), replacement.unix_identity());
        fs::rename(replacement_path, &path).expect("replace with other inode");

        let result = commit(&path, b"Arca edit", Some(&original));

        assert!(matches!(result, Err(VaultError::ExternalFileChanged)));
    }

    #[cfg(unix)]
    #[test]
    fn save_keeps_staged_file_private_and_preserves_a_stricter_mode() {
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir().expect("create fixture directory");
        let path = directory.path().join("vault.kdbx");
        commit(&path, b"fixture", None).expect("create fixture");
        assert_eq!(unix_mode(&fs::metadata(&path).unwrap()), Some(0o600));

        for (before, after) in [(0o600, 0o600), (0o644, 0o600), (0o400, 0o400)] {
            fs::set_permissions(&path, fs::Permissions::from_mode(before))
                .expect("set fixture mode");
            let (_, original) = read_snapshot(&path).expect("read old snapshot");
            commit(&path, b"Arca edit", Some(&original)).expect("save private replacement");
            assert_eq!(unix_mode(&fs::metadata(&path).unwrap()), Some(after));
        }
    }

    #[test]
    fn verification_treats_an_unexpected_digest_as_an_uncertain_commit() {
        let directory = tempfile::tempdir().expect("create fixture directory");
        let path = directory.path().join("vault.kdbx");
        let written = commit(&path, b"fixture", None).expect("create fixture");
        let metadata = fs::metadata(&path).expect("read fixture metadata");

        let result = verify_committed(
            &path,
            &written.path,
            &metadata,
            encrypted_vault_digest(b"other"),
        );

        assert!(matches!(result, Err(VaultError::SaveCommitUncertain)));
        assert!(path.exists());
    }
}

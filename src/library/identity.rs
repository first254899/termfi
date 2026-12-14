use std::fs::{self, File};
use std::io::{self, Read};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Security::Cryptography::{
    BCRYPT_ALG_HANDLE, BCRYPT_HASH_HANDLE, BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS,
    BCRYPT_SHA256_ALGORITHM, BCryptCloseAlgorithmProvider, BCryptCreateHash, BCryptDestroyHash,
    BCryptFinishHash, BCryptHashData, BCryptOpenAlgorithmProvider,
};
use windows::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;

use super::scan::{directory, reparse};

pub(crate) const DIGEST_LEN: usize = 32;
pub(crate) type Digest = [u8; DIGEST_LEN];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Snapshot {
    pub rel: PathBuf,
    pub key: [u8; 24],
    pub size: i64,
    pub modified: i64,
    pub birth: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PathAbsence {
    Absent,
    Present,
    Inconclusive,
}

struct AlgorithmHandle(BCRYPT_ALG_HANDLE);

impl Drop for AlgorithmHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: The handle is owned by this guard and released at most once.
            let _ = unsafe { BCryptCloseAlgorithmProvider(self.0, 0) };
        }
    }
}

struct HashHandle(BCRYPT_HASH_HANDLE);

impl Drop for HashHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: The handle is owned by this guard and released at most once.
            let _ = unsafe { BCryptDestroyHash(self.0) };
        }
    }
}

/// Hash the full file contents with Windows CNG SHA-256 in cancellable chunks.
/// Returns `Ok(None)` when cancellation is observed before EOF.
pub(crate) fn digest_file(path: &Path, cancel: &AtomicBool) -> io::Result<Option<Digest>> {
    let mut algorithm = BCRYPT_ALG_HANDLE::default();
    // SAFETY: Output points to a valid local handle; the SHA-256 algorithm name is static.
    unsafe {
        BCryptOpenAlgorithmProvider(
            &mut algorithm,
            BCRYPT_SHA256_ALGORITHM,
            None::<&windows::core::PCWSTR>,
            BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS(0),
        )
    }
    .ok()
    .map_err(|err| io::Error::other(err.to_string()))?;
    let _algorithm = AlgorithmHandle(algorithm);

    let mut hash = BCRYPT_HASH_HANDLE::default();
    // SAFETY: The algorithm handle is live and the hash output points to a local handle.
    unsafe { BCryptCreateHash(algorithm, &mut hash, None, None, 0) }
        .ok()
        .map_err(|err| io::Error::other(err.to_string()))?;
    let _hash = HashHandle(hash);

    let mut file = File::options()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)?;
    let mut buffer = vec![0u8; 256 * 1024];
    loop {
        if cancel.load(Ordering::Acquire) {
            return Ok(None);
        }
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        // SAFETY: The hash handle is live and the slice is valid for the call duration.
        unsafe { BCryptHashData(hash, &buffer[..read], 0) }
            .ok()
            .map_err(|err| io::Error::other(err.to_string()))?;
    }

    let mut output = [0u8; DIGEST_LEN];
    // SAFETY: The hash handle is live and the output buffer is exactly SHA-256 sized.
    unsafe { BCryptFinishHash(hash, &mut output, 0) }
        .ok()
        .map_err(|err| io::Error::other(err.to_string()))?;
    Ok(Some(output))
}

/// Verify that `root_path` still resolves to the volume/directory identity stored in the catalog.
pub(crate) fn root_accessible(root_path: &Path, expected: &[u8]) -> bool {
    expected.len() == 24 && directory(root_path).is_ok_and(|key| key.as_slice() == expected)
}

fn exact_entry(parent: &Path, name: &std::ffi::OsStr) -> Result<Option<PathBuf>, ()> {
    let entries = fs::read_dir(parent).map_err(|_| ())?;
    let expected: Vec<u16> = name.encode_wide().collect();
    let mut found = None;
    for entry in entries {
        let entry = entry.map_err(|_| ())?;
        let actual: Vec<u16> = entry.file_name().encode_wide().collect();
        if actual == expected {
            if found.is_some() {
                return Err(());
            }
            found = Some(entry.path());
        }
    }
    Ok(found)
}

/// Determine whether an old catalog path is gone by enumerating every component with exact UTF-16
/// spelling comparison. Case-insensitive path probing alone would confuse case-only renames with
/// hard links and copies.
pub(crate) fn old_path_state(root_path: &Path, rel: &Path) -> PathAbsence {
    if rel.as_os_str().is_empty() || rel.is_absolute() {
        return PathAbsence::Inconclusive;
    }
    let mut names = Vec::new();
    for component in rel.components() {
        match component {
            Component::Normal(name) => names.push(name.to_os_string()),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return PathAbsence::Inconclusive;
            }
        }
    }
    let Some((file_name, directories)) = names.split_last() else {
        return PathAbsence::Inconclusive;
    };
    let mut current = root_path.to_path_buf();
    for directory in directories {
        let next = match exact_entry(&current, directory) {
            Ok(Some(path)) => path,
            Ok(None) => return PathAbsence::Absent,
            Err(()) => return PathAbsence::Inconclusive,
        };
        let Ok(meta) = fs::symlink_metadata(&next) else {
            return PathAbsence::Inconclusive;
        };
        if !meta.is_dir() || reparse(&meta) {
            return PathAbsence::Inconclusive;
        }
        current = next;
    }
    match exact_entry(&current, file_name) {
        Ok(Some(_)) => PathAbsence::Present,
        Ok(None) => PathAbsence::Absent,
        Err(()) => PathAbsence::Inconclusive,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn digest_matches_known_sha256_and_honors_cancel() {
        let path =
            std::env::temp_dir().join(format!("termfi_identity_digest_{}.bin", std::process::id()));
        use std::io::Write;
        File::create_new(&path).unwrap().write_all(b"abc").unwrap();
        let cancel = AtomicBool::new(false);
        let digest = digest_file(&path, &cancel).unwrap().unwrap();
        assert_eq!(
            digest
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        cancel.store(true, Ordering::Release);
        assert!(digest_file(&path, &cancel).unwrap().is_none());
        let _ = fs::remove_file(path);
    }

    #[test]
    fn old_path_state_uses_exact_component_spelling() {
        let root =
            std::env::temp_dir().join(format!("termfi_identity_case_{}", std::process::id()));
        assert_eq!(
            old_path_state(&root, Path::new("song")),
            PathAbsence::Inconclusive
        );
        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join("Dir")).unwrap();
        fs::write(root.join("Dir").join("Song.wav"), b"fixture").unwrap();
        let old = Path::new("Dir").join("Song.wav");
        assert_eq!(old_path_state(&root, &old), PathAbsence::Present);
        fs::rename(root.join("Dir"), root.join("tmp")).unwrap();
        fs::rename(root.join("tmp"), root.join("dir")).unwrap();
        assert_eq!(old_path_state(&root, &old), PathAbsence::Absent);
        let _ = fs::remove_dir_all(root);
    }
}

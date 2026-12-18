use std::error::Error;
use std::ffi::OsStr;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use windows::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION, ERROR_WRITE_PROTECT, GENERIC_READ,
    GENERIC_WRITE, HANDLE, WIN32_ERROR,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_NONE, GetDriveTypeW, MOVEFILE_REPLACE_EXISTING,
    MOVEFILE_WRITE_THROUGH, MoveFileExW, OPEN_ALWAYS,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::{FOLDERID_LocalAppData, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
use windows::core::PCWSTR;

const APP_FOLDER_NAME: &str = "TermFi";
const PORTABLE_FOLDER_NAME: &str = "data";
const LOCK_FILE_NAME: &str = "termfi.lock";
const DRIVE_REMOTE_TYPE: u32 = 4;
const MAX_CANDIDATE_ATTEMPTS: usize = 64;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Startup data directory mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataDirMode {
    /// `%LOCALAPPDATA%\TermFi` resolved via `SHGetKnownFolderPath`.
    Default,
    /// `<executable_dir>\data` requested via `--portable`.
    Portable,
}

/// Resolved application paths under an owned local data directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataPaths {
    pub root: PathBuf,
    pub db_path: PathBuf,
    pub config_path: PathBuf,
    pub art_dir: PathBuf,
    pub backups_dir: PathBuf,
    pub logs_dir: PathBuf,
    pub lock_path: PathBuf,
    pub canonical_key: String,
    pub mode: DataDirMode,
}

/// Structured startup and persistence errors for data directory resolution.
#[derive(Debug)]
pub enum DataDirError {
    KnownFolderUnavailable {
        source: io::Error,
    },
    ExecutableDirUnavailable {
        source: io::Error,
    },
    NetworkPathUnsupported {
        path: PathBuf,
        reason: &'static str,
    },
    AlreadyRunning {
        path: PathBuf,
    },
    ReadOnlyOrDenied {
        path: PathBuf,
        portable: bool,
        source: io::Error,
    },
    WriteReplaceFailed {
        path: PathBuf,
        source: io::Error,
    },
    Io {
        operation: &'static str,
        path: PathBuf,
        source: io::Error,
    },
}

impl fmt::Display for DataDirError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::KnownFolderUnavailable { source } => write!(
                f,
                "failed to resolve Windows LocalAppData folder: {source}. \
                 Try launching with --portable in a writable local directory."
            ),
            Self::ExecutableDirUnavailable { source } => write!(
                f,
                "failed to determine executable directory for --portable mode: {source}"
            ),
            Self::NetworkPathUnsupported { path, reason } => write!(
                f,
                "data directory '{}' is not supported ({reason}): \
                 TermFi requires local writable storage for SQLite WAL sidecars.",
                path.display()
            ),
            Self::AlreadyRunning { path } => write!(
                f,
                "another TermFi instance already owns data directory '{}'. \
                 Close the running instance before starting another.",
                path.display()
            ),
            Self::ReadOnlyOrDenied {
                path,
                portable,
                source,
            } => {
                if *portable {
                    write!(
                        f,
                        "portable data directory '{}' is not writable ({source}). \
                         Move TermFi to a writable local folder or run without --portable.",
                        path.display()
                    )
                } else {
                    write!(
                        f,
                        "data directory '{}' is not writable ({source}). \
                         Check folder permissions or launch with --portable in a writable folder.",
                        path.display()
                    )
                }
            }
            Self::WriteReplaceFailed { path, source } => write!(
                f,
                "atomic write/replace verification failed for '{}' ({source}). \
                 Ensure the target filesystem supports local atomic file replacement.",
                path.display()
            ),
            Self::Io {
                operation,
                path,
                source,
            } => write!(f, "failed to {operation} '{}': {source}", path.display()),
        }
    }
}

impl Error for DataDirError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::KnownFolderUnavailable { source }
            | Self::ExecutableDirUnavailable { source }
            | Self::ReadOnlyOrDenied { source, .. }
            | Self::WriteReplaceFailed { source, .. }
            | Self::Io { source, .. } => Some(source),
            Self::NetworkPathUnsupported { .. } | Self::AlreadyRunning { .. } => None,
        }
    }
}

/// Exclusive per-directory instance guard backed by a Windows file handle opened with `FILE_SHARE_NONE`.
///
/// The handle is released automatically on drop or process termination, preventing stale lock files.
#[derive(Debug)]
struct InstanceGuard {
    handle: HANDLE,
}

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        if !self.handle.is_invalid() {
            // SAFETY: `self.handle` is a valid file handle owned exclusively by this guard
            // and closed at most once in `Drop`.
            let _ = unsafe { CloseHandle(self.handle) };
        }
    }
}

/// Owned, verified, single-instance local data directory.
#[derive(Debug)]
pub struct DataDirOwner {
    paths: DataPaths,
    _guard: InstanceGuard,
}

impl DataDirOwner {
    /// Resolve, validate, lock, and verify the application data directory for the chosen mode.
    pub fn acquire(mode: DataDirMode) -> Result<Self, DataDirError> {
        let root = resolve_data_dir_path(mode)?;
        Self::acquire_at(root, mode)
    }

    /// Validate, lock, and verify a specific data directory root (used by `acquire` and tests).
    pub fn acquire_at(root: PathBuf, mode: DataDirMode) -> Result<Self, DataDirError> {
        Self::acquire_at_with(root, mode, next_probe_path, atomic_write_file)
    }

    fn acquire_at_with<P, R>(
        root: PathBuf,
        mode: DataDirMode,
        next_probe: P,
        replace_file: R,
    ) -> Result<Self, DataDirError>
    where
        P: FnMut(&Path) -> PathBuf,
        R: FnMut(&Path, &[u8]) -> Result<(), DataDirError>,
    {
        let portable = mode == DataDirMode::Portable;

        reject_network_path(&root)?;

        fs::create_dir_all(&root)
            .map_err(|source| map_dir_error(&root, "create data directory", portable, source))?;

        let canonical_root = fs::canonicalize(&root).map_err(|source| DataDirError::Io {
            operation: "canonicalize data directory",
            path: root.clone(),
            source,
        })?;

        // Re-check after canonicalization so local junctions/symlinks to UNC shares are rejected.
        reject_network_path(&canonical_root)?;

        let art_dir = canonical_root.join("art");
        let backups_dir = canonical_root.join("backups");
        let logs_dir = canonical_root.join("logs");

        // The scanner can retry an unavailable, disposable cache.
        let _ = fs::create_dir(&art_dir);
        for subdir in [&backups_dir, &logs_dir] {
            fs::create_dir_all(subdir)
                .map_err(|source| map_dir_error(subdir, "create subdirectory", portable, source))?;
        }

        let lock_path = canonical_root.join(LOCK_FILE_NAME);
        let guard = acquire_instance_lock(&lock_path, &canonical_root, portable)?;

        verify_write_replace_with(&canonical_root, portable, next_probe, replace_file)?;

        let canonical_key = canonical_root.to_string_lossy().to_lowercase();
        let paths = DataPaths {
            db_path: canonical_root.join("library.sqlite3"),
            config_path: canonical_root.join("config.toml"),
            art_dir,
            backups_dir,
            logs_dir,
            lock_path,
            root: canonical_root,
            canonical_key,
            mode,
        };

        Ok(Self {
            paths,
            _guard: guard,
        })
    }

    pub fn paths(&self) -> &DataPaths {
        &self.paths
    }
}

/// Resolve the target data directory path without creating or locking it.
pub fn resolve_data_dir_path(mode: DataDirMode) -> Result<PathBuf, DataDirError> {
    resolve_data_dir_with(mode, resolve_local_app_data, resolve_current_exe_dir)
}

fn resolve_data_dir_with<F, G>(
    mode: DataDirMode,
    local_app_data: F,
    exe_dir: G,
) -> Result<PathBuf, DataDirError>
where
    F: FnOnce() -> Result<PathBuf, io::Error>,
    G: FnOnce() -> Result<PathBuf, io::Error>,
{
    match mode {
        DataDirMode::Default => {
            let base = local_app_data()
                .map_err(|source| DataDirError::KnownFolderUnavailable { source })?;
            Ok(base.join(APP_FOLDER_NAME))
        }
        DataDirMode::Portable => {
            let base =
                exe_dir().map_err(|source| DataDirError::ExecutableDirUnavailable { source })?;
            Ok(base.join(PORTABLE_FOLDER_NAME))
        }
    }
}

fn resolve_local_app_data() -> Result<PathBuf, io::Error> {
    // SAFETY: `SHGetKnownFolderPath` allocates a wide string buffer with CoTaskMemAlloc
    // on success, which we convert losslessly via `OsString` and free via `CoTaskMemFree`.
    unsafe {
        let pwstr = SHGetKnownFolderPath(&FOLDERID_LocalAppData, KF_FLAG_DEFAULT, None)
            .map_err(|err| io::Error::other(err.to_string()))?;
        let os_str = pwstr_to_os_string(pwstr.0);
        CoTaskMemFree(Some(pwstr.0 as *const _));
        Ok(PathBuf::from(os_str))
    }
}

fn resolve_current_exe_dir() -> Result<PathBuf, io::Error> {
    let exe = std::env::current_exe()?;
    exe.parent().map(Path::to_path_buf).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "executable path has no parent directory",
        )
    })
}

/// SAFETY: `ptr` must be a valid NUL-terminated UTF-16 string pointer.
unsafe fn pwstr_to_os_string(ptr: *const u16) -> std::ffi::OsString {
    use std::os::windows::ffi::OsStringExt;
    if ptr.is_null() {
        return std::ffi::OsString::new();
    }
    let mut len = 0usize;
    // SAFETY: Caller guarantees `ptr` is NUL-terminated.
    while unsafe { *ptr.add(len) } != 0 {
        len += 1;
    }
    // SAFETY: `ptr..ptr+len` is valid readable UTF-16 memory.
    let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
    std::ffi::OsString::from_wide(slice)
}

fn to_wide_null(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

fn is_unc_wide(wide: &[u16]) -> bool {
    const BS: u16 = b'\\' as u16;
    const Q: u16 = b'?' as u16;

    // Strip trailing NUL if present
    let w = wide.strip_suffix(&[0]).unwrap_or(wide);

    // \\?\UNC\... or \\?\unc\...
    if w.len() >= 8 && w[0] == BS && w[1] == BS && w[2] == Q && w[3] == BS {
        let u = w[4].to_ascii_lowercase_u16();
        let n = w[5].to_ascii_lowercase_u16();
        let c = w[6].to_ascii_lowercase_u16();
        if u == b'u' as u16 && n == b'n' as u16 && c == b'c' as u16 && w[7] == BS {
            return true;
        }
        return false;
    }

    // \\.\... device namespace is not UNC
    if w.len() >= 4 && w[0] == BS && w[1] == BS && w[2] == b'.' as u16 && w[3] == BS {
        return false;
    }

    // Plain \\server\share
    w.len() >= 2 && w[0] == BS && w[1] == BS
}

trait AsciiLowerU16 {
    fn to_ascii_lowercase_u16(self) -> u16;
}

impl AsciiLowerU16 for u16 {
    fn to_ascii_lowercase_u16(self) -> u16 {
        if (b'A' as u16..=b'Z' as u16).contains(&self) {
            self + 32
        } else {
            self
        }
    }
}

fn extract_drive_root_wide(wide: &[u16]) -> Option<Vec<u16>> {
    const BS: u16 = b'\\' as u16;
    const Q: u16 = b'?' as u16;
    const COLON: u16 = b':' as u16;

    let w = wide.strip_suffix(&[0]).unwrap_or(wide);
    let trimmed = if w.len() >= 4 && w[0] == BS && w[1] == BS && w[2] == Q && w[3] == BS {
        &w[4..]
    } else {
        w
    };

    if trimmed.len() >= 2 && trimmed[1] == COLON {
        let letter = trimmed[0];
        let is_ascii_alpha = (b'A' as u16..=b'Z' as u16).contains(&letter)
            || (b'a' as u16..=b'z' as u16).contains(&letter);
        if is_ascii_alpha {
            return Some(vec![letter, COLON, BS, 0]);
        }
    }
    None
}

pub(crate) fn reject_network_path(path: &Path) -> Result<(), DataDirError> {
    let wide = to_wide_null(path.as_os_str());
    if is_unc_wide(&wide) {
        return Err(DataDirError::NetworkPathUnsupported {
            path: path.to_path_buf(),
            reason: "UNC network path",
        });
    }

    if let Some(root_wide) = extract_drive_root_wide(&wide) {
        // SAFETY: `root_wide` is a NUL-terminated UTF-16 drive root such as `C:\`.
        let drive_type = unsafe { GetDriveTypeW(PCWSTR(root_wide.as_ptr())) };
        if drive_type == DRIVE_REMOTE_TYPE {
            return Err(DataDirError::NetworkPathUnsupported {
                path: path.to_path_buf(),
                reason: "mapped network drive",
            });
        }
    }

    Ok(())
}

fn map_dir_error(
    path: &Path,
    operation: &'static str,
    portable: bool,
    source: io::Error,
) -> DataDirError {
    if is_access_or_readonly(&source) {
        DataDirError::ReadOnlyOrDenied {
            path: path.to_path_buf(),
            portable,
            source,
        }
    } else {
        DataDirError::Io {
            operation,
            path: path.to_path_buf(),
            source,
        }
    }
}

fn is_access_or_readonly(err: &io::Error) -> bool {
    if err.kind() == io::ErrorKind::PermissionDenied {
        return true;
    }
    matches!(
        err.raw_os_error().map(|c| WIN32_ERROR(c as u32)),
        Some(ERROR_ACCESS_DENIED) | Some(ERROR_WRITE_PROTECT)
    )
}

fn acquire_instance_lock(
    lock_path: &Path,
    canonical_root: &Path,
    portable: bool,
) -> Result<InstanceGuard, DataDirError> {
    let wide = to_wide_null(lock_path.as_os_str());

    // SAFETY: `wide` is NUL-terminated UTF-16. Opening with `FILE_SHARE_NONE` asks the Windows
    // filesystem to enforce single-owner access across all path aliases (case, 8.3, junctions).
    let result = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            GENERIC_READ.0 | GENERIC_WRITE.0,
            FILE_SHARE_NONE,
            None,
            OPEN_ALWAYS,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    };

    match result {
        Ok(handle) => Ok(InstanceGuard { handle }),
        Err(_) => {
            let io_err = io::Error::last_os_error();
            match io_err.raw_os_error().map(|c| WIN32_ERROR(c as u32)) {
                Some(ERROR_SHARING_VIOLATION) => Err(DataDirError::AlreadyRunning {
                    path: canonical_root.to_path_buf(),
                }),
                Some(ERROR_ACCESS_DENIED) | Some(ERROR_WRITE_PROTECT) => {
                    Err(DataDirError::ReadOnlyOrDenied {
                        path: canonical_root.to_path_buf(),
                        portable,
                        source: io_err,
                    })
                }
                _ => Err(DataDirError::Io {
                    operation: "acquire instance lock",
                    path: lock_path.to_path_buf(),
                    source: io_err,
                }),
            }
        }
    }
}

/// Removes an exclusively created file on drop unless disarmed after a successful rename.
struct OwnedFileGuard {
    path: Option<PathBuf>,
}

impl OwnedFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    fn path(&self) -> &Path {
        self.path.as_deref().unwrap_or_else(|| Path::new(""))
    }

    fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for OwnedFileGuard {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            let _ = fs::remove_file(path);
        }
    }
}

fn next_temp_path(parent: &Path) -> PathBuf {
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    parent.join(format!(".termfi.tmp.{pid}.{seq}"))
}

fn next_probe_path(root: &Path) -> PathBuf {
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    root.join(format!(".termfi.probe.{pid}.{seq}"))
}

/// Create a new file exclusively using `create_new(true)`, retrying occupied candidate names
/// without modifying or deleting any pre-existing file.
fn create_exclusive_candidate<F>(mut next_candidate: F) -> io::Result<(OwnedFileGuard, fs::File)>
where
    F: FnMut() -> PathBuf,
{
    for _ in 0..MAX_CANDIDATE_ATTEMPTS {
        let candidate = next_candidate();
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok((OwnedFileGuard::new(candidate), file)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }

    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "exhausted candidate filenames while creating exclusive file",
    ))
}

/// Atomically write `contents` to `target` using a flushed sibling temp file and
/// Windows `MoveFileExW(MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)`.
pub fn atomic_write_file(target: &Path, contents: &[u8]) -> Result<(), DataDirError> {
    atomic_write_file_with(target, contents, next_temp_path)
}

fn atomic_write_file_with<T>(
    target: &Path,
    contents: &[u8],
    mut next_temp: T,
) -> Result<(), DataDirError>
where
    T: FnMut(&Path) -> PathBuf,
{
    let parent = target
        .parent()
        .ok_or_else(|| DataDirError::WriteReplaceFailed {
            path: target.to_path_buf(),
            source: io::Error::new(
                io::ErrorKind::InvalidInput,
                "target path has no parent directory",
            ),
        })?;

    // Only wrap a path in `OwnedFileGuard` once this invocation exclusively created it.
    let (mut temp_guard, mut file) =
        create_exclusive_candidate(|| next_temp(parent)).map_err(|source| {
            DataDirError::WriteReplaceFailed {
                path: target.to_path_buf(),
                source,
            }
        })?;

    let write_result = (|| -> io::Result<()> {
        file.write_all(contents)?;
        file.sync_all()?;
        Ok(())
    })();
    drop(file);

    if let Err(source) = write_result {
        return Err(DataDirError::WriteReplaceFailed {
            path: target.to_path_buf(),
            source,
        });
    }

    let src_wide = to_wide_null(temp_guard.path().as_os_str());
    let dst_wide = to_wide_null(target.as_os_str());

    // SAFETY: Both `src_wide` and `dst_wide` are valid NUL-terminated UTF-16 paths in the same
    // directory. The temp file handle is already closed before `MoveFileExW`.
    let move_res = unsafe {
        MoveFileExW(
            PCWSTR(src_wide.as_ptr()),
            PCWSTR(dst_wide.as_ptr()),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };

    if move_res.is_err() {
        let source = io::Error::last_os_error();
        return Err(DataDirError::WriteReplaceFailed {
            path: target.to_path_buf(),
            source,
        });
    }

    temp_guard.disarm();
    Ok(())
}

fn verify_write_replace_with<P, R>(
    canonical_root: &Path,
    portable: bool,
    mut next_probe: P,
    mut replace_file: R,
) -> Result<(), DataDirError>
where
    P: FnMut(&Path) -> PathBuf,
    R: FnMut(&Path, &[u8]) -> Result<(), DataDirError>,
{
    let result = (|| -> Result<(), DataDirError> {
        // Exclusively create the initial probe file so pre-existing files are never overwritten or deleted.
        let (probe_guard, mut probe_file) = create_exclusive_candidate(|| {
            next_probe(canonical_root)
        })
        .map_err(|source| DataDirError::WriteReplaceFailed {
            path: canonical_root.to_path_buf(),
            source,
        })?;

        let probe_path = probe_guard.path().to_path_buf();
        (|| -> io::Result<()> {
            probe_file.write_all(b"termfi-probe-v1")?;
            probe_file.sync_all()?;
            Ok(())
        })()
        .map_err(|source| DataDirError::WriteReplaceFailed {
            path: probe_path.clone(),
            source,
        })?;
        drop(probe_file);

        // Replace our exclusively owned probe file atomically and verify the replaced payload.
        replace_file(&probe_path, b"termfi-probe-v2")?;
        let read_back =
            fs::read(&probe_path).map_err(|source| DataDirError::WriteReplaceFailed {
                path: probe_path.clone(),
                source,
            })?;
        if read_back != b"termfi-probe-v2" {
            return Err(DataDirError::WriteReplaceFailed {
                path: probe_path,
                source: io::Error::other("probe file contents did not match replaced payload"),
            });
        }
        Ok(())
    })();

    match result {
        Ok(()) => Ok(()),
        Err(DataDirError::WriteReplaceFailed { source, .. }) if is_access_or_readonly(&source) => {
            Err(DataDirError::ReadOnlyOrDenied {
                path: canonical_root.to_path_buf(),
                portable,
                source,
            })
        }
        Err(err) => Err(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let pid = std::process::id();
            let path = std::env::temp_dir().join(format!("termfi_test_{label}_{pid}_{seq}"));
            fs::create_dir_all(&path).expect("create temp test dir");
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn portable_session_preferences_round_trip_and_preserve_invalid_files() {
        use crate::app::{
            events::AppState,
            preferences::{File, Ui},
        };
        use std::os::windows::fs::OpenOptionsExt;
        let tmp = TempDir::new("session_เพลง");
        let root = tmp.path.join("data");
        let owner = DataDirOwner::acquire_at(root.clone(), DataDirMode::Portable).unwrap();
        let path = owner.paths().config_path.clone();
        fs::write(root.join("shared-output.txt"), "wasapi:test\nSpeakers\n").unwrap();
        let mut config = File::open(path.clone()).unwrap();
        assert_eq!(config.prefs.output.device(), "wasapi:test");
        let mut state = AppState::new_mock(String::new(), false);
        config.prefs.apply(&mut state);
        assert_eq!(state.volume, 50);
        state.volume = 65;
        state.replay_gain = crate::audio::ReplayGain::Album;
        state.mouse_enabled = true;
        state.settings[0].value = "amber".into();
        state.eq_preset = "Custom".into();
        state.eq_bands[2].gain_db = -5;
        config.prefs.update(Ui::capture(&state)).unwrap();
        config
            .prefs
            .output
            .pin("wasapi:เพลง".into(), "ลำโพง".into());
        config.save().unwrap();
        let first = fs::read(&path).unwrap();
        config.prefs.volume = 40;
        config.save().unwrap();
        assert_eq!(fs::read(root.join("config.toml.bak")).unwrap(), first);
        drop(owner);
        let _owner = DataDirOwner::acquire_at(root.clone(), DataDirMode::Portable).unwrap();
        let mut reopened = File::open(path.clone()).unwrap();
        assert_eq!(reopened.prefs.output.device(), "wasapi:เพลง");
        let mut app = AppState::new_mock(String::new(), false);
        reopened.prefs.apply(&mut app);
        assert_eq!(app.volume, 40);
        assert_eq!(app.replay_gain, crate::audio::ReplayGain::Album);
        assert_eq!(app.settings[2].value, "Album");
        assert!(app.mouse_enabled);
        assert_eq!(app.settings[0].value, "amber");
        assert_eq!(app.eq_bands[2].gain_db, -5);
        let before = fs::read(&path).unwrap();
        let locked = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&path)
            .unwrap();
        reopened.prefs.volume = 15;
        assert!(reopened.save().is_err());
        drop(locked);
        assert_eq!(fs::read(&path).unwrap(), before);
        for bad in [
            "version=99",
            "[broken",
            "volume=101",
            "[dsp]\npreamp_db=nan",
            "[dsp]\npreamp_db=12.1",
            "[dsp]\npreamp_db=-24.1",
            "[dsp]\nreplay_gain='invalid'",
        ] {
            fs::write(&path, bad).unwrap();
            assert!(File::open(path.clone()).is_err());
            assert!(reopened.save().is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), bad);
        }
        fs::write(
            &path,
            "[output]\nstrict=true\n[dsp]\npreset='Bad'\n[presets]\nBad=[]",
        )
        .unwrap();
        let config = File::open(path).unwrap();
        assert!(config.prefs.output.shared().is_err());
        let mut app = AppState::new_mock(String::new(), false);
        config.prefs.apply(&mut app);
        assert_eq!(app.eq_preset, "Flat");
        assert!(app.status_notice.is_some());
    }

    #[test]
    fn resolves_default_and_portable_paths() {
        let default_path = resolve_data_dir_with(
            DataDirMode::Default,
            || Ok(PathBuf::from(r"C:\Users\Tester\AppData\Local")),
            || unreachable!(),
        )
        .expect("default resolution");
        assert_eq!(
            default_path,
            PathBuf::from(r"C:\Users\Tester\AppData\Local\TermFi")
        );

        let portable_path = resolve_data_dir_with(
            DataDirMode::Portable,
            || unreachable!(),
            || Ok(PathBuf::from(r"D:\Portable\TermFi")),
        )
        .expect("portable resolution");
        assert_eq!(portable_path, PathBuf::from(r"D:\Portable\TermFi\data"));

        // Verify real Windows KnownFolder resolution succeeds on this host.
        let real_default = resolve_data_dir_path(DataDirMode::Default).expect("real LocalAppData");
        assert_eq!(real_default.file_name(), Some(OsStr::new("TermFi")));
    }

    #[test]
    fn acquires_temp_root_creates_layout_and_releases_on_drop() {
        let tmp = TempDir::new("layout_เพลงไทย");
        let root = tmp.path.join("catalog_เพลงไทย");

        {
            let owner = DataDirOwner::acquire_at(root.clone(), DataDirMode::Portable)
                .expect("acquire temp root");
            let p = owner.paths();
            assert!(p.root.is_dir());
            assert!(p.art_dir.is_dir());
            assert!(p.backups_dir.is_dir());
            assert!(p.logs_dir.is_dir());
            assert!(p.lock_path.is_file());
            assert_eq!(p.db_path.file_name(), Some(OsStr::new("library.sqlite3")));
            assert_eq!(p.config_path.file_name(), Some(OsStr::new("config.toml")));
            assert_eq!(p.mode, DataDirMode::Portable);
        }

        // After drop, a new owner can acquire the same directory cleanly.
        let owner2 =
            DataDirOwner::acquire_at(root, DataDirMode::Portable).expect("re-acquire after drop");
        assert!(owner2.paths().lock_path.is_file());
    }

    #[test]
    fn rejects_second_instance_and_same_path_aliases() {
        let tmp = TempDir::new("lock_alias");
        let root = tmp.path.join("DataRoot");
        let _owner = DataDirOwner::acquire_at(root.clone(), DataDirMode::Default)
            .expect("first owner succeeds");

        // Exact same path fails with AlreadyRunning.
        let err = DataDirOwner::acquire_at(root.clone(), DataDirMode::Default)
            .expect_err("second instance must fail");
        assert!(
            matches!(err, DataDirError::AlreadyRunning { .. }),
            "got {err:?}"
        );

        // Case-changed + relative `..` alias resolves to same directory and fails with AlreadyRunning.
        let alias = tmp.path.join("sub").join("..").join("dataroot");
        fs::create_dir_all(tmp.path.join("sub")).expect("create sub");
        let err_alias = DataDirOwner::acquire_at(alias, DataDirMode::Default)
            .expect_err("case/relative alias must fail");
        assert!(
            matches!(err_alias, DataDirError::AlreadyRunning { .. }),
            "got {err_alias:?}"
        );

        // Extended-length `\\?\` canonical alias also fails with AlreadyRunning.
        let extended_alias = _owner.paths().root.clone();
        let err_ext = DataDirOwner::acquire_at(extended_alias, DataDirMode::Default)
            .expect_err("extended-length alias must fail");
        assert!(
            matches!(err_ext, DataDirError::AlreadyRunning { .. }),
            "got {err_ext:?}"
        );

        // NTFS directory junction alias resolves to same directory and fails with AlreadyRunning.
        let junction = tmp.path.join("junction_alias");
        let output = Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                &junction.to_string_lossy(),
                &root.to_string_lossy(),
            ])
            .output()
            .expect("invoke mklink /J");
        if output.status.success() {
            let err_junction = DataDirOwner::acquire_at(junction.clone(), DataDirMode::Default)
                .expect_err("junction alias must fail");
            assert!(
                matches!(err_junction, DataDirError::AlreadyRunning { .. }),
                "got {err_junction:?}"
            );
            let _ = fs::remove_dir(&junction);
        }
    }

    #[test]
    fn rejects_unc_network_paths() {
        for unc in [
            r"\\server\share\TermFi",
            r"\\?\UNC\server\share\TermFi",
            r"\\?\unc\fileserver\music\data",
        ] {
            let err = DataDirOwner::acquire_at(PathBuf::from(unc), DataDirMode::Portable)
                .expect_err("UNC path must be rejected");
            assert!(
                matches!(err, DataDirError::NetworkPathUnsupported { .. }),
                "expected NetworkPathUnsupported for {unc}, got {err:?}"
            );
            assert!(
                err.to_string().contains("local writable storage"),
                "error message should be actionable: {err}"
            );
        }
    }

    #[test]
    fn rejects_denied_write_and_readonly_portable_folder() {
        let tmp = TempDir::new("readonly");
        let root = tmp.path.join("usb_ro");
        fs::create_dir_all(&root).expect("create root");

        // Mark lock file read-only so CreateFileW(GENERIC_WRITE) fails with ERROR_ACCESS_DENIED.
        let lock_file = root.join(LOCK_FILE_NAME);
        fs::write(&lock_file, b"").expect("create lock file");
        let mut perms = fs::metadata(&lock_file).expect("metadata").permissions();
        perms.set_readonly(true);
        fs::set_permissions(&lock_file, perms).expect("set readonly");

        let err = DataDirOwner::acquire_at(root.clone(), DataDirMode::Portable)
            .expect_err("readonly lock file must fail");
        assert!(
            matches!(err, DataDirError::ReadOnlyOrDenied { portable: true, .. }),
            "got {err:?}"
        );
        let msg = err.to_string();
        assert!(msg.contains("portable data directory"), "msg={msg}");
        assert!(
            msg.contains("usb_ro"),
            "msg should include resolved path: {msg}"
        );

        // Restore write permission so TempDir cleanup succeeds (Windows FILE_ATTRIBUTE_READONLY).
        let mut perms = fs::metadata(&lock_file).expect("metadata").permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        fs::set_permissions(&lock_file, perms).expect("clear readonly");
    }

    #[test]
    fn atomic_write_replaces_existing_file_and_handles_unicode() {
        let tmp = TempDir::new("atomic_replace");
        let target = tmp.path.join("config_เพลง.toml");

        atomic_write_file(&target, b"version = 1\n").expect("initial atomic write");
        assert_eq!(fs::read(&target).expect("read v1"), b"version = 1\n");

        atomic_write_file(&target, b"version = 1\nvolume = 80\n").expect("replace atomic write");
        assert_eq!(
            fs::read(&target).expect("read v2"),
            b"version = 1\nvolume = 80\n"
        );
    }

    #[test]
    fn startup_probe_and_temp_collisions_preserve_sentinels_and_succeed() {
        let tmp = TempDir::new("startup_collision");
        let root = tmp.path.join("data");
        fs::create_dir_all(&root).expect("create root");

        let probe_sentinel_bytes = b"SENTINEL-PROBE-BYTES-0123456789";
        let temp_sentinel_bytes = b"SENTINEL-TEMP-BYTES-9876543210";

        let colliding_probe = root.join(".termfi.probe.sentinel");
        let fresh_probe = root.join(".termfi.probe.fresh");
        let colliding_temp = root.join(".termfi.tmp.sentinel");

        fs::write(&colliding_probe, probe_sentinel_bytes).expect("seed probe sentinel");
        fs::write(&colliding_temp, temp_sentinel_bytes).expect("seed temp sentinel");

        let mut probe_attempt = 0usize;
        let mut temp_attempt = 0usize;

        let owner = DataDirOwner::acquire_at_with(
            root.clone(),
            DataDirMode::Portable,
            |dir| {
                probe_attempt += 1;
                if probe_attempt == 1 {
                    dir.join(".termfi.probe.sentinel")
                } else if probe_attempt == 2 {
                    dir.join(".termfi.probe.fresh")
                } else {
                    next_probe_path(dir)
                }
            },
            |target, bytes| {
                atomic_write_file_with(target, bytes, |dir| {
                    temp_attempt += 1;
                    if temp_attempt == 1 {
                        dir.join(".termfi.tmp.sentinel")
                    } else {
                        next_temp_path(dir)
                    }
                })
            },
        )
        .expect("startup should recover from probe and temp name collisions");

        assert!(probe_attempt >= 2, "expected probe retry after collision");
        assert!(temp_attempt >= 2, "expected temp retry after collision");
        assert_eq!(
            fs::read(&colliding_probe).expect("read probe sentinel"),
            probe_sentinel_bytes
        );
        assert_eq!(
            fs::read(&colliding_temp).expect("read temp sentinel"),
            temp_sentinel_bytes
        );
        assert!(
            !fresh_probe.exists(),
            "owned fresh probe file should be cleaned up after verification"
        );
        drop(owner);
    }

    #[test]
    fn atomic_write_exhausted_temp_candidates_preserves_occupied_temp_and_destination() {
        let tmp = TempDir::new("temp_exhausted");
        let target = tmp.path.join("config.toml");
        let occupied_temp = tmp.path.join(".termfi.tmp.occupied");

        let target_bytes = b"ORIGINAL-TARGET-CONTENT";
        let temp_bytes = b"OCCUPIED-TEMP-SENTINEL";
        fs::write(&target, target_bytes).expect("seed target");
        fs::write(&occupied_temp, temp_bytes).expect("seed occupied temp");

        let err = atomic_write_file_with(&target, b"NEW-CONTENT", |parent| {
            parent.join(".termfi.tmp.occupied")
        })
        .expect_err("exhausted temp candidates must fail");

        assert!(
            matches!(
                err,
                DataDirError::WriteReplaceFailed { ref source, .. }
                    if source.kind() == io::ErrorKind::AlreadyExists
            ),
            "got {err:?}"
        );
        assert_eq!(
            fs::read(&occupied_temp).expect("occupied temp must not be deleted"),
            temp_bytes
        );
        assert_eq!(
            fs::read(&target).expect("target must remain unchanged"),
            target_bytes
        );
    }

    #[test]
    fn atomic_write_replacement_failure_preserves_destination_and_cleans_temp() {
        let tmp = TempDir::new("replace_fail");
        let target = tmp.path.join("config.toml");
        let original_bytes = b"ORIGINAL-DESTINATION-BYTES";
        fs::write(&target, original_bytes).expect("seed destination");

        // Hold an open handle without FILE_SHARE_DELETE so Windows MoveFileExW fails to replace it.
        let held = fs::File::open(&target).expect("open destination handle");
        let err = atomic_write_file(&target, b"FAILED-REPLACEMENT-BYTES")
            .expect_err("replacement must fail while destination is open");
        drop(held);

        assert!(
            matches!(err, DataDirError::WriteReplaceFailed { .. }),
            "got {err:?}"
        );
        assert_eq!(
            fs::read(&target).expect("destination must remain unchanged"),
            original_bytes
        );

        let leftover_temps: Vec<_> = fs::read_dir(&tmp.path)
            .expect("read temp dir")
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().starts_with(".termfi.tmp."))
            .collect();
        assert!(
            leftover_temps.is_empty(),
            "owned temp file should be cleaned up on replacement failure: {leftover_temps:?}"
        );
    }
}

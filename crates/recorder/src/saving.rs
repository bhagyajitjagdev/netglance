//! Where the history lives, and the lock that keeps a second recorder from
//! writing to it: two writers would count every byte twice. Evidence:
//! storage 2.5 ("Single writer") and the table of files in storage 2.8.

use std::ffi::OsString;
use std::fs::{DirBuilder, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

/// Names a scratch folder for the history (and the lock) instead of the real one.
pub const DATA_DIR: &str = "NETGLANCE_DATA_DIR";

/// The exit status of a second copy. The service file names it in
/// `RestartPreventExitStatus=`, so systemd does not start it again and again.
pub const ALREADY_RUNNING: u8 = 3;

/// The history file's name inside the data folder.
pub const HISTORY_FILE: &str = "history.sqlite3";

/// The folder name under `$XDG_DATA_HOME`: development builds keep their own.
fn folder_name() -> &'static str {
    if netglance_core::PROFILE == "release" {
        "netglance"
    } else {
        "netglance-devel"
    }
}

fn set(value: Option<OsString>) -> Option<PathBuf> {
    value.filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// The data folder: the hook's, or `$XDG_DATA_HOME/netglance` (with
/// `~/.local/share` when that is unset or not absolute).
pub fn data_dir() -> Option<PathBuf> {
    data_dir_from(
        std::env::var_os(DATA_DIR),
        std::env::var_os("XDG_DATA_HOME"),
        std::env::var_os("HOME"),
    )
}

fn data_dir_from(
    hook: Option<OsString>,
    xdg: Option<OsString>,
    home: Option<OsString>,
) -> Option<PathBuf> {
    if let Some(dir) = set(hook) {
        return Some(dir);
    }
    let base = set(xdg)
        .filter(|p| p.is_absolute())
        .or_else(|| set(home).map(|h| h.join(".local/share")))?;
    Some(base.join(folder_name()))
}

/// The lock file. With the hook set it sits in the scratch folder, so a
/// test run never blocks, or is blocked by, the real recorder.
pub fn lock_path(data: &Path) -> PathBuf {
    lock_path_from(
        std::env::var_os(DATA_DIR).is_some_and(|v| !v.is_empty()),
        data,
        std::env::var_os("XDG_RUNTIME_DIR"),
    )
}

fn lock_path_from(hook: bool, data: &Path, runtime: Option<OsString>) -> PathBuf {
    match set(runtime) {
        Some(runtime) if !hook => runtime.join(netglance_core::APP_ID).join("recorder.lock"),
        _ => data.join("recorder.lock"),
    }
}

/// Creates a folder, and any missing parents, readable only by the user.
/// A folder that is already there is left as it is.
pub fn make_private_dir(path: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(path)
}

/// Held while this recorder runs; the kernel lets go when the process ends,
/// however it ends.
#[derive(Debug)]
pub struct Lock {
    _file: File,
}

#[derive(Debug)]
pub enum LockError {
    /// Another recorder holds it, with its process ID when known.
    Held(Option<u32>),
    Io(io::Error),
}

impl std::fmt::Display for LockError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LockError::Held(Some(pid)) => {
                write!(f, "another recorder is already running (process {pid})")
            }
            LockError::Held(None) => write!(f, "another recorder is already running"),
            LockError::Io(e) => write!(f, "{e}"),
        }
    }
}

impl Lock {
    pub fn take(path: &Path) -> Result<Self, LockError> {
        if let Some(parent) = path.parent() {
            make_private_dir(parent).map_err(LockError::Io)?;
        }
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(path)
            .map_err(LockError::Io)?;
        match rustix::fs::flock(&file, rustix::fs::FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => {}
            Err(e) if e == rustix::io::Errno::WOULDBLOCK => {
                let mut text = String::new();
                let pid = file
                    .read_to_string(&mut text)
                    .ok()
                    .and_then(|_| text.trim().parse().ok());
                return Err(LockError::Held(pid));
            }
            Err(e) => return Err(LockError::Io(e.into())),
        }
        // Ours now: say who holds it, for the next one's message.
        file.set_len(0)
            .and_then(|()| file.seek(SeekFrom::Start(0)))
            .and_then(|_| writeln!(file, "{}", std::process::id()))
            .map_err(LockError::Io)?;
        Ok(Self { _file: file })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicU32, Ordering};

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static N: AtomicU32 = AtomicU32::new(0);
            Scratch(std::env::temp_dir().join(format!(
                "netglance-saving-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            )))
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn os(s: &str) -> Option<OsString> {
        Some(OsString::from(s))
    }

    #[test]
    fn the_data_folder_follows_the_hook_then_xdg_then_home() {
        let name = folder_name();
        assert_eq!(
            data_dir_from(os("/scratch"), os("/x"), os("/home/u")),
            Some("/scratch".into())
        );
        assert_eq!(
            data_dir_from(None, os("/x/data"), os("/home/u")),
            Some(PathBuf::from("/x/data").join(name))
        );
        // Relative or empty XDG_DATA_HOME is ignored, as the spec says.
        for xdg in [os("relative"), os(""), None] {
            assert_eq!(
                data_dir_from(os(""), xdg, os("/home/u")),
                Some(PathBuf::from("/home/u/.local/share").join(name))
            );
        }
        assert_eq!(data_dir_from(None, None, None), None);
    }

    #[test]
    fn development_builds_keep_their_own_folder() {
        if netglance_core::PROFILE == "release" {
            assert_eq!(folder_name(), "netglance");
        } else {
            assert_eq!(folder_name(), "netglance-devel");
        }
    }

    #[test]
    fn the_lock_sits_in_the_runtime_folder_unless_the_hook_is_set() {
        let data = Path::new("/scratch");
        assert_eq!(
            lock_path_from(false, data, os("/run/user/1000")),
            PathBuf::from("/run/user/1000")
                .join(netglance_core::APP_ID)
                .join("recorder.lock")
        );
        assert_eq!(
            lock_path_from(true, data, os("/run/user/1000")),
            data.join("recorder.lock")
        );
        assert_eq!(
            lock_path_from(false, data, None),
            data.join("recorder.lock")
        );
    }

    #[test]
    fn new_folders_are_private_and_old_ones_are_left_alone() {
        let s = Scratch::new();
        let deep = s.0.join("a/b");
        make_private_dir(&deep).expect("create");
        for dir in [&s.0, &s.0.join("a"), &deep] {
            let mode = std::fs::metadata(dir).expect("meta").permissions().mode() & 0o777;
            assert_eq!(mode, 0o700, "{}", dir.display());
        }
        std::fs::set_permissions(&deep, std::fs::Permissions::from_mode(0o750)).expect("chmod");
        make_private_dir(&deep).expect("again");
        let mode = std::fs::metadata(&deep).expect("meta").permissions().mode() & 0o777;
        assert_eq!(mode, 0o750);
    }

    #[test]
    fn a_second_lock_is_refused_with_the_holder_named() {
        let s = Scratch::new();
        let path = s.0.join("run/recorder.lock");
        let first = Lock::take(&path).expect("first");
        match Lock::take(&path) {
            Err(LockError::Held(pid)) => assert_eq!(pid, Some(std::process::id())),
            other => panic!("expected Held, got {other:?}"),
        }
        drop(first);
        Lock::take(&path).expect("free again once the holder is gone");
    }
}

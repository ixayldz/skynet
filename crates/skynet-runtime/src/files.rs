//! Watches which files change on disk while a task runs, so "saved" is a fact and not the
//! model's guess (`docs/07-BRAIN.md` §7). Only names are read, never contents.

use std::collections::HashMap;
use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::thread::JoinHandle;

use skynet_core::traits::{FileChange, FileEvent, FileJournal};
use tokio::sync::watch;
use windows::Wdk::System::Threading::{NtQueryInformationProcess, ProcessCommandLineInformation};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree, UNICODE_STRING};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ACTION_ADDED, FILE_ACTION_MODIFIED, FILE_ACTION_REMOVED,
    FILE_ACTION_RENAMED_NEW_NAME, FILE_ACTION_RENAMED_OLD_NAME, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OVERLAPPED, FILE_LIST_DIRECTORY, FILE_NOTIFY_CHANGE_DIR_NAME,
    FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_INFORMATION,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, GetDriveTypeW, OPEN_EXISTING,
    ReadDirectoryChangesW,
};
use windows::Win32::System::Diagnostics::Debug::{
    SEM_FAILCRITICALERRORS, SetThreadErrorMode, THREAD_ERROR_MODE,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Threading::{
    CreateEventW, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Shell::CommandLineToArgvW;
use windows::core::PCWSTR;

/// Room for one batch of change records (64 KiB is the most that works on network drives).
const BUFFER_BYTES: usize = 64 * 1024;
/// Most files remembered per task.
const FILES_MAX: usize = 16 * 1024;
/// Answers of `GetDriveTypeW`.
const DRIVE_REMOVABLE: u32 = 2;
const DRIVE_FIXED: u32 = 3;
const DRIVE_REMOTE: u32 = 4;
/// Folders at the top of a drive in which only Windows and installers write.
const SYSTEM_FOLDERS: [&str; 7] = [
    "$recycle.bin",
    "windows",
    "program files",
    "program files (x86)",
    "programdata",
    "system volume information",
    "recovery",
];

/// An owned Win32 handle.
struct Owned(HANDLE);

// SAFETY: these kernel handles may be used and closed from any thread.
unsafe impl Send for Owned {}
// SAFETY: as above; the calls made through a shared reference are thread-safe.
unsafe impl Sync for Owned {}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: the handle was opened by this module and is closed exactly once.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

#[derive(Default)]
struct Log {
    order: Vec<PathBuf>,
    events: HashMap<PathBuf, FileEvent>,
}

struct Shared {
    log: Mutex<Log>,
    /// Records were lost or a place could not be watched.
    gaps: AtomicBool,
    stop: AtomicBool,
    version: watch::Sender<u64>,
}

impl Shared {
    fn record(&self, path: PathBuf, event: FileEvent) {
        if is_noise(&path) {
            return;
        }
        {
            let mut log = self.log.lock().unwrap_or_else(PoisonError::into_inner);
            // A new file stays "created" while the program keeps writing to it.
            let event = match (log.events.get(&path), event) {
                (Some(FileEvent::Created), FileEvent::Modified) => FileEvent::Created,
                (Some(old @ FileEvent::Renamed { .. }), FileEvent::Modified) => old.clone(),
                (_, event) => event,
            };
            if !log.events.contains_key(&path) {
                if log.order.len() >= FILES_MAX {
                    self.gaps.store(true, Ordering::Release);
                    return;
                }
                log.order.push(path.clone());
            }
            log.events.insert(path, event);
        }
        self.version.send_modify(|version| *version += 1);
    }
}

/// Lock files, temporary files and Windows' own bookkeeping.
fn is_noise(path: &Path) -> bool {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let extension = path
        .extension()
        .map(|ext| ext.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let whole = path.to_string_lossy().to_lowercase();
    name.starts_with("~$")
        || name.starts_with("~wr")
        || matches!(
            extension.as_str(),
            "tmp"
                | "lnk"
                | "url"
                | "crdownload"
                | "partial"
                | "log"
                | "etl"
                | "db"
                | "db-wal"
                | "db-shm"
        )
        || whole
            .split('\\')
            .nth(1)
            .is_some_and(|top| SYSTEM_FOLDERS.contains(&top))
        || (whole.contains(r"\appdata\") && !whole.contains(r"\appdata\local\temp\"))
}

/// Watches the local drives until it is dropped.
pub struct FileWatch {
    shared: Arc<Shared>,
    watchers: Vec<(Arc<Owned>, JoinHandle<()>)>,
}

impl std::fmt::Debug for FileWatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileWatch")
            .field("places", &self.watchers.len())
            .finish_non_exhaustive()
    }
}

impl FileWatch {
    /// Starts watching every local drive.
    #[must_use]
    pub fn start() -> Self {
        let mut places = Vec::new();
        let mut network = false;
        for letter in b'A'..=b'Z' {
            let drive = PathBuf::from(format!("{}:\\", char::from(letter)));
            match drive_kind(&drive) {
                DRIVE_FIXED => places.push(drive),
                // A card reader or USB port without a medium cannot receive files.
                DRIVE_REMOVABLE if has_medium(&drive) => places.push(drive),
                DRIVE_REMOTE => network = true,
                _ => {}
            }
        }
        let watch = Self::over(&places);
        if network {
            // Servers do not reliably report changes below a folder.
            watch.shared.gaps.store(true, Ordering::Release);
        }
        watch
    }

    /// Starts watching `places` with everything below them. Changes made after this returns
    /// are not missed.
    #[must_use]
    pub fn over(places: &[PathBuf]) -> Self {
        let shared = Arc::new(Shared {
            log: Mutex::default(),
            gaps: AtomicBool::new(places.is_empty()),
            stop: AtomicBool::new(false),
            version: watch::channel(0).0,
        });
        let mut watchers = Vec::new();
        for place in places {
            let (ready, started) = mpsc::sync_channel(1);
            let spawned = open_directory(place).and_then(|directory| {
                let directory = Arc::new(directory);
                let (handle, root, own) =
                    (Arc::clone(&directory), place.clone(), Arc::clone(&shared));
                std::thread::Builder::new()
                    .name("skynet-files".to_owned())
                    .spawn(move || watch_directory(&handle, &root, &own, &ready))
                    .ok()
                    .map(|thread| (directory, thread))
            });
            // The thread answers once Windows records changes for this place.
            match spawned {
                Some(watcher) if started.recv().is_ok() => watchers.push(watcher),
                _ => shared.gaps.store(true, Ordering::Release),
            }
        }
        Self { shared, watchers }
    }
}

impl Drop for FileWatch {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        for (directory, thread) in self.watchers.drain(..) {
            // The thread may be between two reads, so ask until it has ended.
            while !thread.is_finished() {
                // SAFETY: the directory handle is open; without a pending read the call
                // fails harmlessly.
                unsafe {
                    let _ = CancelIoEx(directory.0, None);
                }
                std::thread::yield_now();
            }
            let _ = thread.join();
        }
    }
}

impl FileJournal for FileWatch {
    fn reset(&self) {
        *self
            .shared
            .log
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Log::default();
    }

    fn changes(&self) -> Vec<FileChange> {
        let log = self
            .shared
            .log
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        log.order
            .iter()
            .filter_map(|path| {
                Some(FileChange {
                    path: path.to_string_lossy().into_owned(),
                    event: log.events.get(path)?.clone(),
                    folder: path.is_dir(),
                })
            })
            .collect()
    }

    fn complete(&self) -> bool {
        !self.shared.gaps.load(Ordering::Acquire)
    }

    fn subscribe(&self) -> watch::Receiver<u64> {
        self.shared.version.subscribe()
    }

    fn documents(&self, pid: u32) -> Vec<String> {
        command_line(pid)
            .iter()
            .skip(1)
            .map(PathBuf::from)
            .filter(|path| {
                // Asking an unreachable server would block for a long time.
                path.is_absolute() && (is_remote(path) || path.is_file())
            })
            .map(|path| path.to_string_lossy().into_owned())
            .collect()
    }
}

fn wide(text: &Path) -> Vec<u16> {
    text.as_os_str().encode_wide().chain([0]).collect()
}

fn drive_kind(root: &Path) -> u32 {
    let root = wide(root);
    // SAFETY: `root` is a NUL-terminated string that outlives the call.
    unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) }
}

fn is_remote(path: &Path) -> bool {
    let drive: String = path.to_string_lossy().chars().take(3).collect();
    drive.starts_with(r"\\") || drive_kind(Path::new(&drive)) == DRIVE_REMOTE
}

/// Whether a removable drive has a readable medium, without Windows' "insert a disk" box.
fn has_medium(root: &Path) -> bool {
    let mut before = THREAD_ERROR_MODE::default();
    // SAFETY: changes only this thread's error mode and restores it below.
    unsafe {
        let _ = SetThreadErrorMode(SEM_FAILCRITICALERRORS, Some(&raw mut before));
    }
    let ready = root.is_dir();
    // SAFETY: as above.
    unsafe {
        let _ = SetThreadErrorMode(before, None);
    }
    ready
}

fn open_directory(path: &Path) -> Option<Owned> {
    let name = wide(path);
    // SAFETY: `name` is NUL-terminated and outlives the call; the handle is owned below.
    unsafe {
        CreateFileW(
            PCWSTR(name.as_ptr()),
            FILE_LIST_DIRECTORY.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED,
            None,
        )
    }
    .ok()
    .map(Owned)
}

fn watch_directory(directory: &Owned, root: &Path, shared: &Shared, ready: &mpsc::SyncSender<()>) {
    // SAFETY: creates an unnamed event that `Owned` closes.
    let Ok(event) = (unsafe { CreateEventW(None, true, false, None) }).map(Owned) else {
        return;
    };
    // u32 elements give the records their required alignment.
    let mut buffer = vec![0u32; BUFFER_BYTES / 4];
    let mut renamed_from: Option<PathBuf> = None;
    while !shared.stop.load(Ordering::Acquire) {
        let mut filled = 0u32;
        let mut pending = OVERLAPPED {
            hEvent: event.0,
            ..OVERLAPPED::default()
        };
        // SAFETY: the buffer and `pending` stay alive and in place until the operation has
        // ended: GetOverlappedResult waits for it, also after a cancellation.
        let read = unsafe {
            ReadDirectoryChangesW(
                directory.0,
                buffer.as_mut_ptr().cast(),
                u32::try_from(BUFFER_BYTES).unwrap_or(0),
                true,
                FILE_NOTIFY_CHANGE_FILE_NAME
                    | FILE_NOTIFY_CHANGE_DIR_NAME
                    | FILE_NOTIFY_CHANGE_LAST_WRITE,
                None,
                Some(&raw mut pending),
                None,
            )
            .and_then(|()| {
                // From here on Windows records every change until the handle closes.
                let _ = ready.try_send(());
                GetOverlappedResult(directory.0, &raw const pending, &raw mut filled, true)
            })
        };
        if shared.stop.load(Ordering::Acquire) {
            return;
        }
        if read.is_err() {
            shared.gaps.store(true, Ordering::Release);
            return;
        }
        if filled == 0 {
            // More changes than fit into the buffer.
            shared.gaps.store(true, Ordering::Release);
            continue;
        }
        for (action, name) in records(&buffer, filled as usize) {
            let path = root.join(name);
            match action {
                a if a == FILE_ACTION_ADDED.0 => shared.record(path, FileEvent::Created),
                a if a == FILE_ACTION_MODIFIED.0 => {
                    // Folders are "modified" whenever something in them changes.
                    if !path.is_dir() {
                        shared.record(path, FileEvent::Modified);
                    }
                }
                a if a == FILE_ACTION_REMOVED.0 => shared.record(path, FileEvent::Removed),
                a if a == FILE_ACTION_RENAMED_OLD_NAME.0 => renamed_from = Some(path),
                a if a == FILE_ACTION_RENAMED_NEW_NAME.0 => {
                    let from = renamed_from.take();
                    let event = match from {
                        // Programs save into a temporary file and rename it.
                        Some(from) if !is_noise(&from) => FileEvent::Renamed {
                            from: from.to_string_lossy().into_owned(),
                        },
                        _ => FileEvent::Modified,
                    };
                    shared.record(path, event);
                }
                _ => {}
            }
        }
    }
}

/// The `(action, relative path)` records of one filled buffer.
fn records(buffer: &[u32], filled: usize) -> Vec<(u32, OsString)> {
    const HEADER: usize = std::mem::offset_of!(FILE_NOTIFY_INFORMATION, FileName);
    let mut out = Vec::new();
    let mut at = 0usize;
    while at + HEADER <= filled && at % 4 == 0 {
        // Layout: next offset, action, name length in bytes, name in UTF-16.
        let (next, action, bytes) = (buffer[at / 4], buffer[at / 4 + 1], buffer[at / 4 + 2]);
        let end = at + HEADER + bytes as usize;
        if end > filled {
            break;
        }
        let units: Vec<u16> = (at + HEADER..end)
            .step_by(2)
            .map(|byte| {
                let word = buffer[byte / 4].to_ne_bytes();
                u16::from_ne_bytes([word[byte % 4], word[byte % 4 + 1]])
            })
            .collect();
        out.push((action, OsString::from_wide(&units)));
        if next == 0 {
            break;
        }
        at += next as usize;
    }
    out
}

/// The arguments a program was started with; empty when they cannot be read.
fn command_line(pid: u32) -> Vec<OsString> {
    // SAFETY: opens a query-only handle that `Owned` closes.
    let Ok(process) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) })
    else {
        return Vec::new();
    };
    let process = Owned(process);
    // The answer is a UNICODE_STRING followed by its text; u64 elements align it.
    let mut buffer = vec![0u64; 8 * 1024];
    let mut needed = 0u32;
    // SAFETY: the buffer is writable for the given size, and the text the returned
    // structure points to lies inside the same buffer, which outlives its use.
    unsafe {
        let status = NtQueryInformationProcess(
            process.0,
            ProcessCommandLineInformation,
            buffer.as_mut_ptr().cast(),
            u32::try_from(buffer.len() * 8).unwrap_or(0),
            &raw mut needed,
        );
        if status.is_err() {
            return Vec::new();
        }
        let line = &*buffer.as_ptr().cast::<UNICODE_STRING>();
        if line.Buffer.is_null() || line.Length == 0 {
            return Vec::new();
        }
        let mut text =
            std::slice::from_raw_parts(line.Buffer.0, usize::from(line.Length) / 2).to_vec();
        text.push(0);
        let mut count = 0i32;
        let list = CommandLineToArgvW(PCWSTR(text.as_ptr()), &raw mut count);
        if list.is_null() {
            return Vec::new();
        }
        let arguments = (0..usize::try_from(count).unwrap_or(0))
            .map(|index| OsString::from_wide((*list.add(index)).as_wide()))
            .collect();
        let _ = LocalFree(Some(HLOCAL(list.cast())));
        arguments
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    /// Waits until `done` holds for the changes seen so far.
    fn wait(watch: &FileWatch, done: impl Fn(&[FileChange]) -> bool) -> Vec<FileChange> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let mut versions = watch.subscribe();
        runtime.block_on(async {
            let limit = tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let changes = watch.changes();
                    if done(&changes) {
                        return changes;
                    }
                    versions.changed().await.unwrap();
                }
            });
            limit
                .await
                .unwrap_or_else(|_| panic!("saw {:?}", watch.changes()))
        })
    }

    fn find<'a>(changes: &'a [FileChange], end: &str) -> Option<&'a FileChange> {
        changes.iter().find(|change| change.path.ends_with(end))
    }

    #[test]
    fn saves_renames_and_folders_are_seen_and_noise_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("eski.txt");
        std::fs::write(&old, "x").unwrap();
        let watch = FileWatch::over(&[dir.path().to_path_buf()]);
        assert!(watch.complete());
        std::fs::create_dir(dir.path().join("Arşiv")).unwrap();
        std::fs::write(dir.path().join("~$rapor.docx"), "lock").unwrap();
        std::fs::write(dir.path().join("Arşiv").join("rapor.docx"), "saved").unwrap();
        std::fs::rename(&old, dir.path().join("yeni.txt.txt")).unwrap();
        // How Office saves: write a temporary file, then rename it over the document.
        std::fs::write(dir.path().join("a.tmp"), "new").unwrap();
        std::fs::rename(dir.path().join("a.tmp"), dir.path().join("tablo.csv")).unwrap();
        let changes = wait(&watch, |c| find(c, "tablo.csv").is_some());
        assert!(
            find(&changes, "Arşiv").is_some_and(|c| c.folder),
            "{changes:?}"
        );
        assert_eq!(
            find(&changes, "rapor.docx").unwrap().event,
            FileEvent::Created
        );
        assert!(matches!(
            &find(&changes, "yeni.txt.txt").unwrap().event,
            FileEvent::Renamed { from } if from.ends_with("eski.txt")
        ));
        assert_eq!(
            find(&changes, "tablo.csv").unwrap().event,
            FileEvent::Modified
        );
        assert!(find(&changes, "~$rapor.docx").is_none() && find(&changes, "a.tmp").is_none());
        watch.reset();
        assert_eq!(watch.changes(), Vec::new());
    }

    #[test]
    fn bookkeeping_of_windows_and_programs_is_noise() {
        for path in [
            r"C:\Windows\Temp\report.txt",
            r"C:\ProgramData\x\report.txt",
            r"D:\$RECYCLE.BIN\S-1\$R1.docx",
            r"C:\Users\a\AppData\Roaming\Microsoft\Office\report.docx",
            r"C:\Users\a\Documents\~$report.docx",
        ] {
            assert!(is_noise(Path::new(path)), "{path}");
        }
        for path in [
            r"C:\Users\a\Documents\report.docx",
            r"C:\Users\a\AppData\Local\Temp\report.docx",
            r"C:\work\windows\report.docx",
        ] {
            assert!(!is_noise(Path::new(path)), "{path}");
        }
    }

    #[test]
    #[ignore = "watches the real drives"]
    fn watching_every_drive_starts_fast_and_sees_a_save() {
        let begin = std::time::Instant::now();
        let watch = FileWatch::start();
        let started = begin.elapsed();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("skynet-journal.txt"), "x").unwrap();
        wait(&watch, |c| find(c, "skynet-journal.txt").is_some());
        let begin = std::time::Instant::now();
        let complete = watch.complete();
        drop(watch);
        println!(
            "start {started:?}, stop {:?}, complete {complete}",
            begin.elapsed()
        );
        assert!(started < Duration::from_millis(200), "{started:?}");
    }

    #[test]
    fn a_place_that_cannot_be_watched_is_a_gap() {
        let watch = FileWatch::over(&[PathBuf::from(r"C:\no such folder here")]);
        assert!(!watch.complete());
    }

    #[test]
    fn documents_come_from_the_command_line() {
        // This test's own process was started without a document.
        let watch = FileWatch::over(&[]);
        assert_ne!(command_line(std::process::id()), Vec::<OsString>::new());
        assert_eq!(watch.documents(std::process::id()), Vec::<String>::new());
        assert_eq!(watch.documents(0), Vec::<String>::new());
    }
}

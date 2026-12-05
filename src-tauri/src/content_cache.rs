//! Reuse a byte comparison only while Windows grants read caching on both files.
//! Source reads can also be reused under a live lease, independently of the destination.
use indexmap::IndexMap;
use std::cell::UnsafeCell;
use std::ffi::c_void;
use std::fs::File;
use std::io;
use std::mem::size_of;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::ptr::{addr_of_mut, null, null_mut};
use std::sync::{Arc, LazyLock, Mutex};
use windows_sys::Win32::Foundation::{ERROR_IO_PENDING, INVALID_HANDLE_VALUE, WAIT_TIMEOUT};
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::Ioctl::*;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::System::IO::*;

// Bound the kernel resources retained by the application. Eviction only costs a reread.
const MAX_PAIRS: usize = 4096;
type Entries = IndexMap<(PathBuf, PathBuf), (Lease, Lease)>;
static ENTRIES: LazyLock<Mutex<Entries>> = LazyLock::new(Mutex::default);
type SourceEntries = IndexMap<PathBuf, (Lease, crate::catalog::Hash)>;
static SOURCES: LazyLock<Mutex<SourceEntries>> = LazyLock::new(Mutex::default);

pub(crate) fn source_hash(
    path: &Path,
    file: &File,
    strict: bool,
    catalog: Option<&crate::catalog::Catalog>,
) -> io::Result<crate::catalog::Hash> {
    let cached = {
        let mut sources = SOURCES.lock().unwrap();
        sources.swap_remove(path)
    };
    if !strict {
        if let Some((lease, hash)) = cached {
            if lease.matches(file) && lease.intact() {
                remember_source(path, lease, hash);
                return Ok(hash);
            }
        }
    }
    let lease = (!strict).then(|| Lease::acquire(file)).flatten();
    #[cfg(test)]
    SOURCE_READS.set(SOURCE_READS.get() + 1);
    let hash = crate::catalog::hash_file(file, catalog)?;
    if let Some(lease) = lease.filter(Lease::intact) {
        remember_source(path, lease, hash);
    }
    Ok(hash)
}

fn remember_source(path: &Path, lease: Lease, hash: crate::catalog::Hash) {
    let mut sources = SOURCES.lock().unwrap();
    if sources.len() >= MAX_PAIRS {
        sources.drain(..MAX_PAIRS / 8);
    }
    sources.insert(path.to_owned(), (lease, hash));
}

#[cfg(test)]
thread_local! { pub(crate) static SOURCE_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

pub(crate) fn equal(
    src: &Path,
    dst: &Path,
    source: &File,
    saved: &File,
    catalog: Option<&crate::catalog::Catalog>,
) -> io::Result<bool> {
    let key = (src.to_owned(), dst.to_owned());
    let cached = ENTRIES.lock().unwrap().swap_remove(&key);
    if let Some((a, b)) = cached {
        if a.matches(source) && b.matches(saved) && a.intact() && b.intact() {
            remember(key, (a, b));
            return Ok(true);
        }
    }

    // ReOpenFile binds each request to the exact object being read, even across renames.
    let leases = Lease::acquire(source).and_then(|a| Some((a, Lease::acquire(saved)?)));
    let matched = crate::backup::compare_open_files(source, saved, catalog)?;
    if matched {
        if let Some((a, b)) = leases {
            if a.intact() && b.intact() {
                remember(key, (a, b));
            }
        }
    }
    Ok(matched)
}

fn remember(key: (PathBuf, PathBuf), pair: (Lease, Lease)) {
    let mut entries = ENTRIES.lock().unwrap();
    if entries.len() >= MAX_PAIRS {
        entries.drain(..MAX_PAIRS / 8);
    }
    entries.insert(key, pair);
}

struct Request {
    overlapped: OVERLAPPED,
    input: REQUEST_OPLOCK_INPUT_BUFFER,
    output: REQUEST_OPLOCK_OUTPUT_BUFFER,
}

struct Lease {
    file: Arc<Mutex<Option<File>>>,
    volume_path: Vec<u16>,
    event: OwnedHandle,
    wait: PTP_WAIT,
    request: Box<UnsafeCell<Request>>,
    pending: bool,
}

// The three I/O buffers have stable heap addresses. Only the kernel modifies them
// while pending. The callback accesses just the separately allocated file mutex.
// Drop drains the callback and the I/O request before freeing either allocation.
unsafe impl Send for Lease {}

unsafe extern "system" fn on_break(
    _: PTP_CALLBACK_INSTANCE,
    ctx: *mut c_void,
    _: PTP_WAIT,
    _: u32,
) {
    // Closing the handle acknowledges even a downgrade to a read-only oplock.
    // Do this on notification, so a rename/delete does not wait for another backup.
    let file = unsafe { &*ctx.cast::<Mutex<Option<File>>>() };
    drop(file.lock().unwrap().take());
}

impl Lease {
    fn acquire(reader: &File) -> Option<Self> {
        if !supported_volume(reader) {
            return None;
        }
        // A volume GUID name is available for local volumes. Network redirectors
        // manage their own oplocks; never request one directly on a remote file.
        let volume_path = volume_path(reader)?;
        let handle = unsafe {
            ReOpenFile(
                reader.as_raw_handle(),
                FILE_READ_ATTRIBUTES,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                FILE_FLAG_OVERLAPPED,
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return None;
        }
        let file = Arc::new(Mutex::new(Some(unsafe { File::from_raw_handle(handle) })));
        let event = unsafe { CreateEventW(null(), 1, 0, null()) };
        if event.is_null() {
            return None;
        }
        let event = unsafe { OwnedHandle::from_raw_handle(event) };
        let request = Box::new(UnsafeCell::new(Request {
            overlapped: OVERLAPPED {
                hEvent: event.as_raw_handle(),
                ..Default::default()
            },
            input: REQUEST_OPLOCK_INPUT_BUFFER {
                StructureVersion: REQUEST_OPLOCK_CURRENT_VERSION as u16,
                StructureLength: size_of::<REQUEST_OPLOCK_INPUT_BUFFER>() as u16,
                RequestedOplockLevel: OPLOCK_LEVEL_CACHE_READ | OPLOCK_LEVEL_CACHE_HANDLE,
                Flags: REQUEST_OPLOCK_INPUT_FLAG_REQUEST,
            },
            output: Default::default(),
        }));
        let ctx = Arc::as_ptr(&file).cast_mut().cast();
        let wait = unsafe { CreateThreadpoolWait(Some(on_break), ctx, null()) };
        if wait == 0 {
            return None;
        }
        let mut lease = Self {
            file,
            volume_path,
            event,
            wait,
            request,
            pending: false,
        };
        let buf = lease.request.get();
        let ok = unsafe {
            DeviceIoControl(
                handle,
                FSCTL_REQUEST_OPLOCK,
                addr_of_mut!((*buf).input).cast(),
                size_of::<REQUEST_OPLOCK_INPUT_BUFFER>() as u32,
                addr_of_mut!((*buf).output).cast(),
                size_of::<REQUEST_OPLOCK_OUTPUT_BUFFER>() as u32,
                null_mut(),
                addr_of_mut!((*buf).overlapped),
            )
        };
        // Only ERROR_IO_PENDING denotes a granted oplock. In particular a writable
        // memory mapping can prevent Windows from granting read caching.
        if ok != 0 || io::Error::last_os_error().raw_os_error() != Some(ERROR_IO_PENDING as i32) {
            return None;
        }
        lease.pending = true;
        unsafe { SetThreadpoolWait(wait, lease.event.as_raw_handle(), null()) };
        Some(lease)
    }

    fn intact(&self) -> bool {
        unsafe { WaitForSingleObject(self.event.as_raw_handle(), 0) == WAIT_TIMEOUT }
    }

    fn matches(&self, reader: &File) -> bool {
        if !self.intact() || !volume_path(reader).is_some_and(|p| self.volume_path == p) {
            return false;
        }
        let Some(current) = file_identity(reader) else {
            return false;
        };
        let file = self.file.lock().unwrap();
        file.as_ref().and_then(file_identity) == Some(current)
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        unsafe {
            SetThreadpoolWait(self.wait, null_mut(), null());
            WaitForThreadpoolWaitCallbacks(self.wait, 1);
            CloseThreadpoolWait(self.wait);
            if let Some(file) = self.file.lock().unwrap().take() {
                if self.pending {
                    let ov = addr_of_mut!((*self.request.get()).overlapped);
                    CancelIoEx(file.as_raw_handle(), ov);
                    let mut bytes = 0;
                    GetOverlappedResult(file.as_raw_handle(), ov, &mut bytes, 1);
                }
            }
        }
    }
}

fn supported_volume(file: &File) -> bool {
    let mut name = [0u16; 16];
    let ok = unsafe {
        GetVolumeInformationByHandleW(
            file.as_raw_handle(),
            null_mut(),
            0,
            null_mut(),
            null_mut(),
            null_mut(),
            name.as_mut_ptr(),
            name.len() as u32,
        )
    };
    let len = name.iter().position(|&c| c == 0).unwrap_or(name.len());
    ok != 0
        && matches!(
            String::from_utf16_lossy(&name[..len]).as_str(),
            "NTFS" | "exFAT"
        )
}

// The name can be rebound by replacing an ancestor directory. Compare live file IDs
// on open handles, not an ID saved before a rename (FAT-family IDs can change).
// Use a volume GUID path as well, since different volumes can have the same serial.
pub(crate) fn file_identity(file: &File) -> Option<(u64, u64)> {
    let h = file.as_raw_handle();
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(h, &mut info) } == 0 {
        return None;
    }
    let id = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
    (id != 0 && info.nNumberOfLinks != 0).then_some((u64::from(info.dwVolumeSerialNumber), id))
}

pub(crate) fn volume_path(file: &File) -> Option<Vec<u16>> {
    let h = file.as_raw_handle();
    let mut path = vec![0u16; 512];
    loop {
        let n = unsafe {
            GetFinalPathNameByHandleW(h, path.as_mut_ptr(), path.len() as u32, VOLUME_NAME_GUID)
        } as usize;
        if n == 0 {
            return None;
        }
        if n < path.len() {
            path.truncate(n);
            return Some(path);
        }
        path.resize(n + 1, 0);
    }
}

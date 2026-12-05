use super::{Child, Identity};
use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io;
use std::mem::{offset_of, size_of};
use std::os::windows::ffi::OsStringExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use windows_sys::Win32::Foundation::ERROR_NO_MORE_FILES;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::Ioctl::*;
use windows_sys::Win32::System::IO::DeviceIoControl;

fn invalid() -> io::Error {
    io::Error::from(io::ErrorKind::InvalidData)
}

fn bytes<const N: usize>(b: &[u8], at: usize) -> io::Result<[u8; N]> {
    b.get(at..at + N)
        .and_then(|s| s.try_into().ok())
        .ok_or_else(invalid)
}

fn directory(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .access_mode(FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
}

fn info(f: &File) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
    let mut value = BY_HANDLE_FILE_INFORMATION::default();
    // All handles in this module are owned by File. The output is initialized on success.
    if unsafe { GetFileInformationByHandle(f.as_raw_handle(), &mut value) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if value.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(invalid());
    }
    Ok(value)
}

fn id(i: &BY_HANDLE_FILE_INFORMATION) -> u64 {
    (u64::from(i.nFileIndexHigh) << 32) | u64::from(i.nFileIndexLow)
}

#[derive(Clone, Copy)]
pub(super) enum FileAccess {
    CheckWriters,
    PublishedUnderLock,
}

impl FileAccess {
    fn metadata(self, path: &Path) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
        #[cfg(test)]
        super::INDEX_FILE_CHECKS.set(super::INDEX_FILE_CHECKS.get() + 1);
        let mut open = OpenOptions::new();
        open.share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        if matches!(self, Self::PublishedUnderLock) {
            // The app's writers have closed their staging handles. A second
            // hard link can have a writer outside the locked common root.
            let attributes = info(&open.access_mode(FILE_READ_ATTRIBUTES).open(path)?)?;
            if attributes.nNumberOfLinks == 1 {
                return Ok(attributes);
            }
        }
        // NTFS can coalesce repeated writes until the writer closes. The data
        // handle excludes writers on sources, external destinations and hard links.
        info(
            &open
                .access_mode(windows_sys::Win32::Foundation::GENERIC_READ)
                .open(path)?,
        )
    }
}

pub(super) struct Volume {
    handle: File,
    pub identity: Identity,
    pub first: i64,
    pub end: i64,
}

impl Volume {
    pub fn open(root: &Path) -> io::Result<Self> {
        let dir = directory(root)?;
        let details = info(&dir)?;
        let mut fs_name = [0u16; 32];
        // Both buffers below are writable for the lengths passed to Win32.
        if unsafe {
            GetVolumeInformationByHandleW(
                dir.as_raw_handle(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                fs_name.as_mut_ptr(),
                fs_name.len() as u32,
            )
        } == 0
            || !fs_name.starts_with(&[b'N' as u16, b'T' as u16, b'F' as u16, b'S' as u16, 0])
        {
            return Err(invalid());
        }
        let mut name = vec![0u16; 32768];
        let n = unsafe {
            GetFinalPathNameByHandleW(
                dir.as_raw_handle(),
                name.as_mut_ptr(),
                name.len() as u32,
                VOLUME_NAME_GUID,
            )
        } as usize;
        if n == 0 || n >= name.len() {
            return Err(invalid());
        }
        let end = name[..n]
            .iter()
            .position(|&c| c == b'}' as u16)
            .ok_or_else(invalid)?;
        let guid = String::from_utf16(&name[..=end]).map_err(|_| invalid())?;
        if !guid.starts_with(r"\\?\Volume{") {
            return Err(invalid());
        }
        // Unprivileged USN requests use a handle to the volume's root directory.
        // Omitting the trailing separator opens the raw device instead.
        let handle = OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(format!("{guid}\\"))?;
        let mut output = [0u8; 128];
        let len = ioctl(&handle, FSCTL_QUERY_USN_JOURNAL, None, &mut output)?;
        let journal = &output[..len];
        let first =
            i64::from_le_bytes(bytes(journal, 8)?).max(i64::from_le_bytes(bytes(journal, 24)?));
        let end = i64::from_le_bytes(bytes(journal, 16)?);
        if first < 0 || end < first {
            return Err(invalid());
        }
        // Range tracking may emit V4 records with a different layout.
        if len >= 64 && u32::from_le_bytes(bytes(journal, 60)?) != 0 {
            return Err(invalid());
        }
        Ok(Self {
            handle,
            first,
            end,
            identity: Identity {
                guid,
                serial: details.dwVolumeSerialNumber,
                root: id(&details),
                journal: u64::from_le_bytes(bytes(journal, 0)?),
            },
        })
    }

    pub fn replay(&self, mut cursor: i64, mut event: impl FnMut(u64, u64, u32)) -> io::Result<()> {
        if cursor < self.first || cursor > self.end {
            return Err(invalid());
        }
        if cursor == self.end {
            return Ok(());
        }
        let mut output = vec![0u8; 64 * 1024];
        while cursor < self.end {
            let input = READ_USN_JOURNAL_DATA_V1 {
                StartUsn: cursor,
                ReasonMask: u32::MAX,
                UsnJournalID: self.identity.journal,
                MinMajorVersion: 2,
                MaxMajorVersion: 3,
                ..Default::default()
            };
            let len = ioctl(
                &self.handle,
                FSCTL_READ_UNPRIVILEGED_USN_JOURNAL,
                Some(&input),
                &mut output,
            )
            .or_else(|_| {
                ioctl(
                    &self.handle,
                    FSCTL_READ_USN_JOURNAL,
                    Some(&input),
                    &mut output,
                )
            })?;
            let page = &output[..len];
            let next = i64::from_le_bytes(bytes(page, 0)?);
            if next <= cursor {
                return Err(invalid());
            }
            let mut records = page.get(8..).ok_or_else(invalid)?;
            while !records.is_empty() {
                let length = u32::from_le_bytes(bytes(records, 0)?) as usize;
                if length < 60 || !length.is_multiple_of(8) {
                    return Err(invalid());
                }
                let record = records.get(..length).ok_or_else(invalid)?;
                let (parent_at, usn_at, reason_at) = match u16::from_le_bytes(bytes(record, 4)?) {
                    2 => (16, 24, 40),
                    3 if length >= 76
                        && u64::from_le_bytes(bytes(record, 16)?) == 0
                        && u64::from_le_bytes(bytes(record, 32)?) == 0 =>
                    {
                        (24, 40, 56)
                    }
                    _ => return Err(invalid()),
                };
                let usn = i64::from_le_bytes(bytes(record, usn_at)?);
                if usn < cursor || usn >= next {
                    return Err(invalid());
                }
                if usn < self.end {
                    event(
                        u64::from_le_bytes(bytes(record, 8)?),
                        u64::from_le_bytes(bytes(record, parent_at)?),
                        u32::from_le_bytes(bytes(record, reason_at)?),
                    );
                }
                records = &records[length..];
            }
            cursor = next;
        }
        Ok(())
    }
}

fn ioctl(
    f: &File,
    code: u32,
    input: Option<&READ_USN_JOURNAL_DATA_V1>,
    out: &mut [u8],
) -> io::Result<usize> {
    let mut used = 0;
    // A synchronous call borrows input and output only until DeviceIoControl returns.
    let ok = unsafe {
        DeviceIoControl(
            f.as_raw_handle(),
            code,
            input.map_or(std::ptr::null(), |v| std::ptr::from_ref(v).cast()),
            if input.is_some() {
                size_of::<READ_USN_JOURNAL_DATA_V1>() as u32
            } else {
                0
            },
            out.as_mut_ptr().cast(),
            out.len() as u32,
            &mut used,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    if used as usize > out.len() {
        return Err(invalid());
    }
    Ok(used as usize)
}

pub(super) fn children(
    root: &Path,
    relative: &Path,
    expected: u64,
    access: FileAccess,
    include: &impl Fn(&Path, bool) -> bool,
    known_file: impl Fn(&str, u64) -> Option<(u64, u64)>,
) -> io::Result<Vec<Child>> {
    let absolute = root.join(relative);
    let dir = directory(&absolute)?;
    if id(&info(&dir)?) != expected {
        return Err(invalid());
    }
    // This API supplies file references and metadata for an entire directory page.
    let mut aligned = vec![0u64; 8192];
    let mut result = Vec::new();
    loop {
        let size = (aligned.len() * 8) as u32;
        let ok = unsafe {
            GetFileInformationByHandleEx(
                dir.as_raw_handle(),
                FileIdBothDirectoryInfo,
                aligned.as_mut_ptr().cast(),
                size,
            )
        };
        if ok == 0 {
            let e = io::Error::last_os_error();
            return if e.raw_os_error() == Some(ERROR_NO_MORE_FILES as i32) {
                Ok(result)
            } else {
                Err(e)
            };
        }
        // The allocation is fully initialized, aligned and lives for the whole parse.
        let mut page =
            unsafe { std::slice::from_raw_parts(aligned.as_ptr().cast::<u8>(), size as usize) };
        loop {
            let next = u32::from_le_bytes(bytes(page, 0)?) as usize;
            let record = if next == 0 {
                page
            } else {
                page.get(..next).ok_or_else(invalid)?
            };
            let start = offset_of!(FILE_ID_BOTH_DIR_INFO, FileName);
            let len = u32::from_le_bytes(bytes(
                record,
                offset_of!(FILE_ID_BOTH_DIR_INFO, FileNameLength),
            )?) as usize;
            let raw = record.get(start..start + len).ok_or_else(invalid)?;
            let (units, trailing) = raw.as_chunks::<2>();
            if units.is_empty() || !trailing.is_empty() {
                return Err(invalid());
            }
            let wide: Vec<u16> = units.iter().copied().map(u16::from_le_bytes).collect();
            let name = OsString::from_wide(&wide)
                .into_string()
                .map_err(|_| invalid())?;
            let attrs = u32::from_le_bytes(bytes(
                record,
                offset_of!(FILE_ID_BOTH_DIR_INFO, FileAttributes),
            )?);
            let is_dir = attrs & FILE_ATTRIBUTE_DIRECTORY != 0;
            if name != "." && name != ".." && include(&relative.join(&name), is_dir) {
                if attrs & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DEVICE) != 0 {
                    return Err(invalid());
                }
                let child_id =
                    u64::from_le_bytes(bytes(record, offset_of!(FILE_ID_BOTH_DIR_INFO, FileId))?);
                let (size, modified) = if is_dir {
                    (0, 0)
                } else {
                    let listed = (
                        u64::from_le_bytes(bytes(
                            record,
                            offset_of!(FILE_ID_BOTH_DIR_INFO, EndOfFile),
                        )?),
                        u64::from_le_bytes(bytes(
                            record,
                            offset_of!(FILE_ID_BOTH_DIR_INFO, LastWriteTime),
                        )?),
                    );
                    if known_file(&name, child_id) == Some(listed) {
                        listed
                    } else {
                        // Directory times may be stale for hard links. New or journalled
                        // files still require the writer and identity checks on a handle.
                        let current = access.metadata(&absolute.join(&name))?;
                        if id(&current) != child_id
                            || current.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0
                        {
                            return Err(invalid());
                        }
                        (
                            (u64::from(current.nFileSizeHigh) << 32)
                                | u64::from(current.nFileSizeLow),
                            (u64::from(current.ftLastWriteTime.dwHighDateTime) << 32)
                                | u64::from(current.ftLastWriteTime.dwLowDateTime),
                        )
                    }
                };
                result.push(Child {
                    name,
                    dir: is_dir,
                    id: child_id,
                    size,
                    modified,
                });
            }
            if next == 0 {
                break;
            }
            page = &page[next..];
        }
    }
}

#[cfg(test)]
use super::Backend;
use super::{destination_key, wide_path};
#[cfg(test)]
use std::{fs, ptr};
use std::{
    io,
    path::{Component, Path, Prefix},
};
use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
#[cfg(test)]
use windows_sys::Win32::Storage::FileSystem::{
    CopyFile2, CopyFileExW, COPYFILE2_EXTENDED_PARAMETERS, COPY_FILE_NO_BUFFERING,
};
use windows_sys::Win32::Storage::FileSystem::{
    FindClose, FindFirstFileW, MoveFileExW, WIN32_FIND_DATAW,
};

#[cfg(test)]
pub(super) fn copy(source: &Path, staging: &Path, backend: Backend) -> io::Result<()> {
    let source_name = extended_path(source)?;
    let staging_name = extended_path(staging)?;
    // The engine has already reserved the staging file. The native APIs may overwrite it.
    let result = if matches!(backend, Backend::CopyFile2) {
        let params = COPYFILE2_EXTENDED_PARAMETERS {
            dwSize: std::mem::size_of::<COPYFILE2_EXTENDED_PARAMETERS>() as u32,
            ..Default::default()
        };
        // SAFETY: paths are terminated and the parameter block stays alive for the call.
        let code = unsafe { CopyFile2(source_name.as_ptr(), staging_name.as_ptr(), &params) };
        if code >= 0 {
            Ok(())
        } else if code as u32 >> 16 == 0x8007 {
            Err(io::Error::from_raw_os_error(code & 0xffff))
        } else {
            Err(io::Error::other(format!(
                "CopyFile2 HRESULT 0x{:08X}",
                code as u32
            )))
        }
    } else {
        let flags = if matches!(backend, Backend::CopyFileExUnbuffered) {
            COPY_FILE_NO_BUFFERING
        } else {
            0
        };
        // SAFETY: the paths are terminated and no callback or cancellation buffer is supplied.
        let ok = unsafe {
            CopyFileExW(
                source_name.as_ptr(),
                staging_name.as_ptr(),
                None,
                ptr::null(),
                ptr::null_mut(),
                flags,
            )
        };
        if ok != 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    };
    match result {
        Err(error) if matches!(error.raw_os_error(), Some(1 | 50 | 120)) => {
            fs::copy(source, staging).map(|_| ())
        }
        result => result,
    }
}

pub(super) fn publish_new(staging: &Path, destination: &Path) -> io::Result<()> {
    let source = extended_path(staging)?;
    let dest = extended_path(destination)?;
    // SAFETY: both paths are NUL-terminated and live for the call.
    if unsafe { MoveFileExW(source.as_ptr(), dest.as_ptr(), 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub(super) fn destination_exists(path: &Path) -> io::Result<bool> {
    use std::os::windows::ffi::OsStringExt;

    let name = extended_path(path)?;
    let mut found = WIN32_FIND_DATAW::default();
    // SAFETY: name is NUL-terminated and found is writable for the call.
    let search = unsafe { FindFirstFileW(name.as_ptr(), &mut found) };
    if search == INVALID_HANDLE_VALUE {
        let error = io::Error::last_os_error();
        return if error.kind() == io::ErrorKind::NotFound {
            Ok(false)
        } else {
            Err(error)
        };
    }
    // SAFETY: FindFirstFileW returned a valid search handle.
    unsafe { FindClose(search) };
    let end = found
        .cFileName
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(found.cFileName.len());
    let actual = std::ffi::OsString::from_wide(&found.cFileName[..end]);
    // FindFirstFileW returns the real name even when the input is an 8.3 alias.
    // Overwriting through an alias could also overwrite a skipped backup file.
    if destination_key(Path::new(&actual)) != destination_key(Path::new(path.file_name().unwrap()))
    {
        return Err(io::Error::other(
            "保存先の名前が既存ファイルの短い名前と重なっています。",
        ));
    }
    Ok(true)
}

fn extended_path(path: &Path) -> io::Result<Vec<u16>> {
    if matches!(path.components().next(), Some(Component::Prefix(prefix)) if prefix.kind().is_verbatim())
    {
        return Ok(wide_path(path));
    }
    let path = std::path::absolute(path)?;
    let wide = wide_path(&path);
    let (prefix, rest) = match path.components().next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::Disk(_) => (r"\\?\", &wide[..]),
            Prefix::UNC(..) => (r"\\?\UNC\", &wide[2..]),
            _ => return Ok(wide),
        },
        _ => return Ok(wide),
    };
    Ok(prefix.encode_utf16().chain(rest.iter().copied()).collect())
}

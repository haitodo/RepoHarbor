use std::path::Path;

#[cfg(not(windows))]
pub(crate) fn workers(_source: &Path, _destination: &Path) -> usize {
    2
}

#[cfg(windows)]
pub(crate) use windows::workers;

#[cfg(windows)]
mod windows {
    use super::Path;
    use std::fs::{File, OpenOptions};
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use std::ptr;
    use windows_sys::Win32::Storage::FileSystem::{
        BusTypeFileBackedVirtual as BUS_FILE_BACKED, BusTypeNvme as BUS_NVME,
        BusTypeUsb as BUS_USB, BusTypeVirtual as BUS_VIRTUAL, GetDriveTypeW,
        GetVolumeNameForVolumeMountPointW, GetVolumePathNameW,
        IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
    };
    use windows_sys::Win32::System::Ioctl::{
        PropertyStandardQuery, StorageDeviceProperty, StorageDeviceSeekPenaltyProperty,
        DEVICE_SEEK_PENALTY_DESCRIPTOR, IOCTL_STORAGE_QUERY_PROPERTY, STORAGE_DEVICE_DESCRIPTOR,
        STORAGE_PROPERTY_ID, STORAGE_PROPERTY_QUERY, VOLUME_DISK_EXTENTS,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Medium {
        Unknown,
        Network,
        Usb,
        Rotational,
        Ssd,
        Nvme,
    }

    #[derive(Clone, Copy)]
    struct Profile {
        medium: Medium,
        disk: Option<u32>,
    }

    impl Profile {
        fn new(medium: Medium) -> Self {
            Self { medium, disk: None }
        }
    }

    pub(crate) fn workers(source: &Path, destination: &Path) -> usize {
        let source = mount_point(source);
        let destination = mount_point(destination);
        let same_mount = source.is_some() && source == destination;
        let read = profile(source.as_deref());
        let write = if same_mount {
            read
        } else {
            profile(destination.as_deref())
        };
        worker_limit(read, write, same_mount)
    }

    fn worker_limit(read: Profile, write: Profile, same_mount: bool) -> usize {
        use Medium::*;
        match (read.medium, write.medium) {
            (Rotational, _) | (_, Rotational) => {
                if !same_mount && matches!((read.disk, write.disk), (Some(a), Some(b)) if a != b) {
                    2
                } else {
                    1
                }
            }
            (Nvme, Nvme) => 8,
            (Ssd | Nvme, Ssd | Nvme) => 4,
            _ => 2,
        }
    }

    fn mount_point(path: &Path) -> Option<Vec<u16>> {
        // A first backup may not have created the destination yet.
        let existing = path.ancestors().find_map(|path| path.canonicalize().ok())?;
        let input = super::super::wide_path(&existing);
        let mut mount = vec![0; input.len().max(261)];
        // SAFETY: input is terminated and mount has the advertised capacity.
        let ok =
            unsafe { GetVolumePathNameW(input.as_ptr(), mount.as_mut_ptr(), mount.len() as u32) };
        let end = mount.iter().position(|&c| c == 0)?;
        mount.truncate(end + 1);
        (ok != 0).then_some(mount)
    }

    fn profile(mount: Option<&[u16]>) -> Profile {
        const DRIVE_REMOVABLE: u32 = 2;
        const DRIVE_REMOTE: u32 = 4;

        let Some(mount) = mount else {
            return Profile::new(Medium::Unknown);
        };
        // SAFETY: mount is the terminated path returned by GetVolumePathNameW.
        match unsafe { GetDriveTypeW(mount.as_ptr()) } {
            DRIVE_REMOTE => return Profile::new(Medium::Network),
            DRIVE_REMOVABLE => return Profile::new(Medium::Usb),
            _ => {}
        }
        let Some(volume) = open_volume(mount) else {
            return Profile::new(Medium::Unknown);
        };
        let bus = property::<1024>(&volume, StorageDeviceProperty).and_then(|(bytes, len)| {
            let start = std::mem::offset_of!(STORAGE_DEVICE_DESCRIPTOR, BusType);
            Some(i32::from_le_bytes(
                bytes[..len].get(start..start + 4)?.try_into().ok()?,
            ))
        });
        let seek =
            property::<16>(&volume, StorageDeviceSeekPenaltyProperty).and_then(|(bytes, len)| {
                bytes[..len]
                    .get(std::mem::offset_of!(
                        DEVICE_SEEK_PENALTY_DESCRIPTOR,
                        IncursSeekPenalty
                    ))
                    .copied()
            });
        let medium = match (bus, seek) {
            (Some(BUS_USB), _) => Medium::Usb,
            (Some(BUS_VIRTUAL | BUS_FILE_BACKED), _) => Medium::Unknown,
            (Some(BUS_NVME), Some(0) | None) => Medium::Nvme,
            (_, Some(0)) => Medium::Ssd,
            (_, Some(_)) => Medium::Rotational,
            _ => Medium::Unknown,
        };
        let mut extents = VOLUME_DISK_EXTENTS::default();
        let mut returned = 0;
        // SAFETY: the file owns a live volume handle and extents is writable.
        let ok = unsafe {
            DeviceIoControl(
                volume.as_raw_handle(),
                IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
                ptr::null(),
                0,
                (&mut extents as *mut VOLUME_DISK_EXTENTS).cast(),
                std::mem::size_of::<VOLUME_DISK_EXTENTS>() as u32,
                &mut returned,
                ptr::null_mut(),
            )
        };
        // A spanned or unidentifiable volume cannot prove that the disks differ.
        let disk = (ok != 0
            && returned as usize >= std::mem::size_of::<VOLUME_DISK_EXTENTS>()
            && extents.NumberOfDiskExtents == 1)
            .then_some(extents.Extents[0].DiskNumber);
        Profile { medium, disk }
    }

    fn open_volume(mount: &[u16]) -> Option<File> {
        use std::os::windows::ffi::OsStringExt;
        let mut name = [0u16; 64];
        // SAFETY: both buffers are valid and mount is NUL-terminated.
        let ok = unsafe {
            GetVolumeNameForVolumeMountPointW(mount.as_ptr(), name.as_mut_ptr(), name.len() as u32)
        };
        if ok == 0 {
            return None;
        }
        let end = name.iter().position(|&c| c == 0)?;
        let device = name[..end].strip_suffix(&[b'\\' as u16])?;
        // Omitting the trailing slash opens the volume device, with query-only access.
        OpenOptions::new()
            .access_mode(0)
            .open(std::ffi::OsString::from_wide(device))
            .ok()
    }

    fn property<const N: usize>(
        volume: &File,
        id: STORAGE_PROPERTY_ID,
    ) -> Option<([u8; N], usize)> {
        let query = STORAGE_PROPERTY_QUERY {
            PropertyId: id,
            QueryType: PropertyStandardQuery,
            AdditionalParameters: [0],
        };
        let mut value = [0; N];
        let mut returned = 0;
        // SAFETY: query and value are valid for the provided buffer sizes.
        let ok = unsafe {
            DeviceIoControl(
                volume.as_raw_handle(),
                IOCTL_STORAGE_QUERY_PROPERTY,
                (&query as *const STORAGE_PROPERTY_QUERY).cast(),
                std::mem::size_of::<STORAGE_PROPERTY_QUERY>() as u32,
                value.as_mut_ptr().cast(),
                N as u32,
                &mut returned,
                ptr::null_mut(),
            )
        };
        (ok != 0 && returned as usize <= N).then_some((value, returned as usize))
    }

    #[cfg(test)]
    #[test]
    fn rotational_volumes_use_two_workers_only_for_distinct_physical_disks() {
        let hdd = |disk| Profile {
            medium: Medium::Rotational,
            disk,
        };
        assert_eq!(worker_limit(hdd(Some(1)), hdd(Some(1)), false), 1);
        assert_eq!(worker_limit(hdd(Some(1)), hdd(Some(2)), false), 2);
        assert_eq!(worker_limit(hdd(Some(1)), hdd(None), false), 1);
        assert_eq!(
            worker_limit(
                Profile::new(Medium::Unknown),
                Profile::new(Medium::Nvme),
                false
            ),
            2
        );
    }
}

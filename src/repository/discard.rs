//! Identity and revision of the directory entry Git would restore or recycle.
use std::{
    fs::OpenOptions,
    io,
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    path::Path,
};
use windows::Win32::{
    Foundation::HANDLE,
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_BASIC_INFO,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
        FileBasicInfo, GetFileInformationByHandle, GetFileInformationByHandleEx,
    },
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum DiskVersion {
    Missing,
    File { volume: u32, id: u64, size: u64, changed: i64, written: i64 },
}

impl DiskVersion {
    pub(super) fn read(path: &Path) -> io::Result<Self> {
        // Open the entry, not a symlink's target. Attribute-only access also works on
        // files being edited; the handle is released before Git or the shell needs it.
        let file = match OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES.0)
            .custom_flags((FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).0)
            .open(path)
        {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::Missing),
            Err(e) => return Err(e),
        };
        let handle = HANDLE(file.as_raw_handle());
        let mut entry = BY_HANDLE_FILE_INFORMATION::default();
        let mut basic = FILE_BASIC_INFO::default();
        unsafe {
            GetFileInformationByHandle(handle, &mut entry)?;
            GetFileInformationByHandleEx(handle, FileBasicInfo, (&raw mut basic).cast(), size_of::<FILE_BASIC_INFO>() as u32)?;
        }
        // A nested repository or submodule is not an individually reviewed file.
        if entry.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0 {
            return Err(io::ErrorKind::IsADirectory.into());
        }
        Ok(Self::File {
            volume: entry.dwVolumeSerialNumber,
            id: (u64::from(entry.nFileIndexHigh) << 32) | u64::from(entry.nFileIndexLow),
            size: (u64::from(entry.nFileSizeHigh) << 32) | u64::from(entry.nFileSizeLow),
            changed: basic.ChangeTime,
            written: basic.LastWriteTime,
        })
    }
}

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
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_BASIC_INFO,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
        FileBasicInfo, GetFileInformationByHandle, GetFileInformationByHandleEx,
    },
};

/// The volume and file index of this worktree's Git administration directory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CheckoutId(u32, u64);

impl CheckoutId {
    pub(super) fn read(admin: &Path) -> io::Result<Self> {
        let file = OpenOptions::new().access_mode(FILE_READ_ATTRIBUTES.0)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0).open(admin)?;
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info)?; }
        Ok(Self(info.dwVolumeSerialNumber, u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow)))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DiskVersion {
    Missing,
    File { volume: u32, id: u64, size: u64, changed: i64, written: i64, reparse: bool },
}

impl DiskVersion {
    pub(super) fn read(path: &Path) -> io::Result<Self> {
        // Git restores or recycles the entry, not the target of a symlink.
        Self::inspect(path, true)
    }

    pub(super) fn content(self, root: &Path, path: &str) -> Option<(Self, u64)> {
        let version = match self {
            Self::File { reparse: true, .. } => Self::inspect(&root.join(path), false).ok()?,
            entry => entry,
        };
        match version {
            Self::File { size, .. } => Some((version, size)),
            Self::Missing => None,
        }
    }

    fn inspect(path: &Path, entry: bool) -> io::Result<Self> {
        let mut flags = FILE_FLAG_BACKUP_SEMANTICS;
        if entry {
            flags |= FILE_FLAG_OPEN_REPARSE_POINT;
        }
        let file = match OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES.0)
            .custom_flags(flags.0)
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
            reparse: entry.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0,
        })
    }
}

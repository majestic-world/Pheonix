//! Resolve exactly one component against an open directory, never a newly resolved path.
use std::{ffi::OsStr, fs::File, io, mem::{offset_of, size_of_val}, os::windows::{ffi::OsStrExt, io::{AsRawHandle, FromRawHandle}}, path::Path};
use windows::{
    Wdk::{Foundation::OBJECT_ATTRIBUTES, Storage::FileSystem::{FILE_CREATE, FILE_DELETE_ON_CLOSE, FILE_DIRECTORY_FILE, FILE_OPEN, FILE_OPEN_REPARSE_POINT, FILE_RENAME_INFORMATION, FILE_SYNCHRONOUS_IO_NONALERT, FileRenameInformation, NtCreateFile, NtSetInformationFile}},
    Win32::{Foundation::{HANDLE, NTSTATUS, OBJ_CASE_INSENSITIVE, OBJ_DONT_REPARSE, RtlNtStatusToDosError, UNICODE_STRING}, Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, DELETE, FILE_ATTRIBUTE_NORMAL, FILE_DISPOSITION_INFO, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_MODE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE, FileDispositionInfo, GetFileInformationByHandle, SYNCHRONIZE, SetFileInformationByHandle, WRITE_DAC}, System::IO::IO_STATUS_BLOCK},
    core::PWSTR,
};

#[derive(Clone, Copy)]
pub(crate) enum Mode { Directory, Read, LockedRead, Replace, Rename, Create, Stage, PrivateStage, NewDirectory, StageDirectory, Anchor, TemporaryDirectory }

fn component(name: &OsStr) -> io::Result<Vec<u16>> {
    if Path::new(name).file_name() != Some(name) || name.to_string_lossy().contains([':', '\0']) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(name.encode_wide().collect())
}

fn checked(status: NTSTATUS) -> io::Result<()> {
    if status.0 >= 0 { Ok(()) } else { Err(io::Error::from_raw_os_error(unsafe { RtlNtStatusToDosError(status) } as i32)) }
}

pub(super) fn basename(path: &Path) -> io::Result<&OsStr> { path.file_name().ok_or_else(|| io::ErrorKind::InvalidInput.into()) }

pub(crate) fn file_info(file: &File) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info) }?;
    Ok(info)
}

pub(crate) fn same_file(a: &BY_HANDLE_FILE_INFORMATION, b: &BY_HANDLE_FILE_INFORMATION) -> bool {
    (a.dwVolumeSerialNumber, a.nFileIndexHigh, a.nFileIndexLow)
        == (b.dwVolumeSerialNumber, b.nFileIndexHigh, b.nFileIndexLow)
}

pub(crate) fn delete_on_close(file: &File) -> io::Result<()> {
    let info = FILE_DISPOSITION_INFO { DeleteFile: true };
    unsafe { SetFileInformationByHandle(HANDLE(file.as_raw_handle()), FileDispositionInfo, (&raw const info).cast(), size_of_val(&info) as u32) }?;
    Ok(())
}

pub(crate) fn open(parent: &File, name: &OsStr, mode: Mode) -> io::Result<File> {
    let mut wide = component(name)?;
    let len: u16 = size_of_val(&wide[..]).try_into().map_err(|_| io::ErrorKind::InvalidInput)?;
    let name = UNICODE_STRING { Length: len, MaximumLength: len, Buffer: PWSTR(wide.as_mut_ptr()) };
    let attributes = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        ObjectName: &name, RootDirectory: HANDLE(parent.as_raw_handle()), Attributes: OBJ_CASE_INSENSITIVE | OBJ_DONT_REPARSE,
        ..Default::default()
    };
    let common = FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_REPARSE_POINT;
    let rw = FILE_SHARE_READ | FILE_SHARE_WRITE;
    let (access, share, disposition, options) = match mode {
        Mode::Directory => (FILE_TRAVERSE | FILE_READ_ATTRIBUTES, rw, FILE_OPEN, common | FILE_DIRECTORY_FILE),
        Mode::Read => (FILE_GENERIC_READ, rw | FILE_SHARE_DELETE, FILE_OPEN, common),
        Mode::LockedRead => (FILE_GENERIC_READ, FILE_SHARE_READ, FILE_OPEN, common),
        Mode::Replace => (FILE_GENERIC_READ | DELETE, FILE_SHARE_READ, FILE_OPEN, common),
        Mode::Rename => (DELETE | FILE_READ_ATTRIBUTES, rw, FILE_OPEN, common),
        Mode::Create => (FILE_GENERIC_WRITE, rw, FILE_CREATE, common),
        Mode::Stage => (FILE_GENERIC_WRITE | FILE_READ_ATTRIBUTES | DELETE, FILE_SHARE_READ, FILE_CREATE, common),
        Mode::PrivateStage => (FILE_GENERIC_WRITE | DELETE | WRITE_DAC, FILE_SHARE_MODE(0), FILE_CREATE, common),
        Mode::NewDirectory => (FILE_TRAVERSE | FILE_READ_ATTRIBUTES, rw, FILE_CREATE, FILE_SYNCHRONOUS_IO_NONALERT | FILE_DIRECTORY_FILE),
        Mode::StageDirectory => (FILE_TRAVERSE | FILE_READ_ATTRIBUTES | DELETE, rw, FILE_CREATE, common | FILE_DIRECTORY_FILE),
        Mode::Anchor => (FILE_GENERIC_READ, rw, FILE_OPEN, common),
        Mode::TemporaryDirectory => (FILE_TRAVERSE | FILE_READ_ATTRIBUTES | DELETE, FILE_SHARE_READ, FILE_CREATE, FILE_SYNCHRONOUS_IO_NONALERT | FILE_DIRECTORY_FILE | FILE_DELETE_ON_CLOSE),
    };
    let mut handle = HANDLE::default();
    let mut result = IO_STATUS_BLOCK::default();
    // Synchronous I/O; all counted buffers and both handles remain live through the call.
    checked(unsafe { NtCreateFile(&mut handle, access | SYNCHRONIZE, &attributes, &mut result, None, FILE_ATTRIBUTE_NORMAL, share, disposition, options, None, 0) })?;
    Ok(unsafe { File::from_raw_handle(handle.0) })
}

pub(crate) fn rename(file: &File, parent: &File, target: &OsStr) -> io::Result<()> {
    let name = component(target)?;
    let len = size_of_val(&name[..]);
    let offset = offset_of!(FILE_RENAME_INFORMATION, FileName);
    let size = size_of::<FILE_RENAME_INFORMATION>() + len;
    let mut buffer = vec![0usize; size.div_ceil(size_of::<usize>())];
    let info = buffer.as_mut_ptr().cast::<FILE_RENAME_INFORMATION>();
    let mut status = IO_STATUS_BLOCK::default();
    unsafe {
        (*info).RootDirectory = HANDLE(parent.as_raw_handle());
        (*info).FileNameLength = len.try_into().map_err(|_| io::ErrorKind::InvalidInput)?;
        std::ptr::copy_nonoverlapping(name.as_ptr(), buffer.as_mut_ptr().cast::<u8>().add(offset).cast::<u16>(), name.len());
        // ReplaceIfExists stays zero; the kernel checks collisions for this directory object.
        checked(NtSetInformationFile(HANDLE(file.as_raw_handle()), &mut status, info.cast(), size as u32, FileRenameInformation))
    }
}

//! Enumerate names and attributes from an approved directory, without looking up its path.
use super::Kind;
use std::{
    ffi::{OsStr, OsString},
    fs::File,
    io,
    mem::offset_of,
    os::windows::{ffi::OsStringExt, io::{AsRawHandle, FromRawHandle}},
};
use windows::{
    Wdk::{
        Foundation::OBJECT_ATTRIBUTES,
        Storage::FileSystem::{FILE_DIRECTORY_FILE, FILE_OPEN_REPARSE_POINT, FILE_SYNCHRONOUS_IO_NONALERT, NtOpenFile},
    },
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_FILES, HANDLE, OBJ_DONT_REPARSE, RtlNtStatusToDosError, UNICODE_STRING},
        Storage::FileSystem::{
            FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FULL_DIR_INFO,
            FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
            FILE_SHARE_WRITE, FileFullDirectoryInfo, GetFileInformationByHandleEx, SYNCHRONIZE,
        },
        System::IO::IO_STATUS_BLOCK,
    },
};

pub(crate) fn for_each_child(
    folder: &File,
    mut visit: impl FnMut(&OsStr, Kind) -> io::Result<()>,
) -> io::Result<()> {
    find_child(folder, |name, kind| {
        visit(name, kind)?;
        Ok(None::<()>)
    }).map(|_| ())
}

/// Stop at the first accepted entry without enumerating the rest of the directory.
pub(super) fn find_child<T>(
    folder: &File,
    mut visit: impl FnMut(&OsStr, Kind) -> io::Result<Option<T>>,
) -> io::Result<Option<T>> {
    // Traverse-only pins need not grant list access. Request it only for this object,
    // with an independent enumeration cursor even if the caller lists the handle twice.
    let name = UNICODE_STRING::default();
    let attributes = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: HANDLE(folder.as_raw_handle()),
        ObjectName: &name,
        Attributes: OBJ_DONT_REPARSE,
        ..Default::default()
    };
    let mut handle = HANDLE::default();
    // An empty relative name reopens the directory object itself, not a child.
    let status = unsafe {
        NtOpenFile(
            &mut handle, (FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | SYNCHRONIZE).0,
            &attributes, &mut IO_STATUS_BLOCK::default(),
            (FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE).0,
            (FILE_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT).0,
        )
    };
    if status.0 < 0 {
        return Err(io::Error::from_raw_os_error(unsafe { RtlNtStatusToDosError(status) } as i32));
    }
    let cursor = unsafe { File::from_raw_handle(handle.0) };
    #[repr(align(8))]
    struct Page([u16; 4096]);
    let mut page = Page([0; 4096]);
    loop {
        // Synchronous call; the aligned buffer is writable for the full byte count.
        let result = unsafe {
            GetFileInformationByHandleEx(
                HANDLE(cursor.as_raw_handle()), FileFullDirectoryInfo,
                page.0.as_mut_ptr().cast(), size_of::<Page>() as u32,
            )
        };
        match result {
            Ok(()) => {
                if let Some(found) = visit_page(&page.0, &mut visit)? { return Ok(Some(found)); }
            }
            Err(error) if error.code() == ERROR_NO_MORE_FILES.to_hresult()
                || error.code() == ERROR_FILE_NOT_FOUND.to_hresult() => return Ok(None),
            Err(error) => return Err(error.into()),
        }
    }
}

fn visit_page<T>(
    mut page: &[u16],
    visit: &mut impl FnMut(&OsStr, Kind) -> io::Result<Option<T>>,
) -> io::Result<Option<T>> {
    const NAME: usize = offset_of!(FILE_FULL_DIR_INFO, FileName) / 2;
    loop {
        let header = page.get(..NAME).ok_or(io::ErrorKind::InvalidData)?;
        let dword = |offset: usize| u32::from(header[offset / 2]) | (u32::from(header[offset / 2 + 1]) << 16);
        let next = dword(offset_of!(FILE_FULL_DIR_INFO, NextEntryOffset)) as usize;
        let bytes = dword(offset_of!(FILE_FULL_DIR_INFO, FileNameLength)) as usize;
        let attributes = dword(offset_of!(FILE_FULL_DIR_INFO, FileAttributes));
        if bytes % 2 != 0 || next % 2 != 0 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let end = if next == 0 { page.len() } else { next / 2 };
        let (record, tail) = page.split_at_checked(end).ok_or(io::ErrorKind::InvalidData)?;
        let name = record.get(NAME..NAME + bytes / 2).ok_or(io::ErrorKind::InvalidData)?;
        if !matches!(name, [46] | [46, 46]) {
            let kind = if attributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
                Kind::Link
            } else if attributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0 {
                Kind::Folder
            } else {
                Kind::File
            };
            if let Some(found) = visit(&OsString::from_wide(name), kind)? { return Ok(Some(found)); }
        }
        if next == 0 { return Ok(None); }
        page = tail;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::guard_folders;
    use std::collections::BTreeSet;

    #[test]
    fn an_approved_handle_lists_all_pages_again_from_the_start() {
        let project = tempfile::tempdir().unwrap();
        let expected: BTreeSet<_> = (0..96)
            .map(|i| OsString::from(format!("project-resource-number-{i:03}.txt")))
            .collect();
        for name in &expected { File::create(project.path().join(name)).unwrap(); }
        let pins = guard_folders(project.path(), project.path()).unwrap();
        for _ in 0..2 {
            let mut names = BTreeSet::new();
            for_each_child(pins.last().unwrap(), |name, kind| {
                assert!(kind == Kind::File);
                assert!(names.insert(name.to_owned()), "duplicate directory entry: {name:?}");
                Ok(())
            }).unwrap();
            assert_eq!(names, expected);
        }
    }
}

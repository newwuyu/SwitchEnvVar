use std::ffi::c_void;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{GENERIC_ALL, GENERIC_WRITE, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSidToSidW, GetNamedSecurityInfoW, SE_FILE_OBJECT,
};
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACE_HEADER, DACL_SECURITY_INFORMATION, EqualSid, GetAce, INHERIT_ONLY_ACE,
    IsWellKnownSid, OWNER_SECURITY_INFORMATION, PSID, WinBuiltinAdministratorsSid,
    WinLocalSystemSid,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, DELETE, FILE_APPEND_DATA, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_DELETE_CHILD, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
    FILE_WRITE_ATTRIBUTES, FILE_WRITE_DATA, FILE_WRITE_EA, GetFileInformationByHandle, WRITE_DAC,
    WRITE_OWNER,
};

const WRITE: u32 = GENERIC_ALL
    | GENERIC_WRITE
    | DELETE
    | WRITE_DAC
    | WRITE_OWNER
    | FILE_DELETE_CHILD
    | FILE_WRITE_DATA
    | FILE_APPEND_DATA
    | FILE_WRITE_EA
    | FILE_WRITE_ATTRIBUTES;
const TRUSTED_INSTALLER: &str = "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";

struct LocalMemory(*mut c_void);

impl Drop for LocalMemory {
    fn drop(&mut self) {
        unsafe { LocalFree(self.0) };
    }
}

/// Keep the directory chain stable from validation through process handoff.
/// Opening the directories without FILE_SHARE_DELETE prevents renaming a
/// writable ancestor while allowing normal file creation in sibling folders.
#[derive(Default)]
pub(super) struct PinnedPath {
    directories: Vec<File>,
}

impl PinnedPath {
    fn pin(&mut self, path: &Path) -> io::Result<()> {
        let directory = OpenOptions::new()
            .access_mode(FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        let metadata = directory.metadata()?;
        if !metadata.is_dir() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(unsafe_path(path));
        }
        self.directories.push(directory);
        Ok(())
    }

    pub(super) fn for_directory(path: &Path) -> io::Result<Self> {
        if !path.is_absolute() {
            return Err(unsafe_path(path));
        }
        let mut guard = Self::default();
        let parts: Vec<_> = path
            .ancestors()
            .filter(|part| part.parent().is_some())
            .collect();
        for part in parts.into_iter().rev() {
            guard.pin(part)?;
        }
        Ok(guard)
    }
}

pub(super) fn check(executable: &Path, scratch: Option<&Path>) -> io::Result<PinnedPath> {
    let install = executable.parent().ok_or_else(|| unsafe_path(executable))?;
    let mut guard = PinnedPath::for_directory(install)?;
    let mut trusted_installer = null_mut();
    if unsafe {
        ConvertStringSidToSidW(
            crate::desktop::shell::wide(TRUSTED_INSTALLER).as_ptr(),
            &mut trusted_installer,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let trusted_installer = LocalMemory(trusted_installer);
    check_acl(install, trusted_installer.0)?;
    check_file(executable, trusted_installer.0)?;
    if let Some(scratch) = scratch
        && scratch.try_exists()?
    {
        guard.pin(scratch)?;
        check_acl(scratch, trusted_installer.0)?;
        for item in fs::read_dir(scratch)? {
            check_file(&item?.path(), trusted_installer.0)?;
        }
    }
    Ok(guard)
}

fn check_file(path: &Path, installer: PSID) -> io::Result<()> {
    let file = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if info.nNumberOfLinks != 1 || info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(unsafe_path(path));
    }
    check_acl(path, installer)
}

fn unsafe_path(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!(
            "请检查 {}。程序与更新文件需要管理员写入保护，路径不能包含重解析点。",
            path.display()
        ),
    )
}

fn trusted(sid: PSID, installer: PSID) -> bool {
    !sid.is_null()
        && unsafe {
            IsWellKnownSid(sid, WinBuiltinAdministratorsSid) != 0
                || IsWellKnownSid(sid, WinLocalSystemSid) != 0
                || EqualSid(sid, installer) != 0
        }
}

fn check_acl(path: &Path, installer: PSID) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(unsafe_path(path));
    }
    let mut owner = null_mut();
    let mut dacl = null_mut();
    let mut descriptor = null_mut();
    let result = unsafe {
        GetNamedSecurityInfoW(
            super::wide(path.as_os_str()).as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut dacl,
            null_mut(),
            &mut descriptor,
        )
    };
    if result != 0 {
        return Err(io::Error::from_raw_os_error(result as i32));
    }
    let _descriptor = LocalMemory(descriptor);
    if dacl.is_null() || !trusted(owner, installer) {
        return Err(unsafe_path(path));
    }
    for index in 0..u32::from(unsafe { (*dacl).AceCount }) {
        let mut raw = null_mut();
        if unsafe { GetAce(dacl, index, &mut raw) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let header = unsafe { &*raw.cast::<ACE_HEADER>() };
        if u32::from(header.AceFlags) & INHERIT_ONLY_ACE != 0 {
            continue;
        }
        match header.AceType {
            // ACCESS_ALLOWED_ACE. Other forms of allow ACE require different parsing.
            0 => {
                let ace = unsafe { &*raw.cast::<ACCESS_ALLOWED_ACE>() };
                if ace.Mask & WRITE != 0
                    && !trusted((&raw const ace.SidStart).cast_mut().cast(), installer)
                {
                    return Err(unsafe_path(path));
                }
            }
            4 | 5 | 9 | 11 => return Err(unsafe_path(path)),
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pin_allows_writable_parents_but_blocks_renames_until_both_processes_release() {
        let root = std::env::temp_dir().join(format!("switchenv-pins-{}", uuid::Uuid::new_v4()));
        let parent = root.join("Program Files");
        let installed = parent.join("SwitchEnv-0.2.0");
        let renamed = root.join("renamed");
        fs::create_dir_all(&installed).unwrap();
        let app = PinnedPath::for_directory(&installed).unwrap();
        let runner = PinnedPath::for_directory(&installed).unwrap();
        fs::write(parent.join("unrelated.txt"), b"sibling").unwrap();
        assert!(fs::rename(&parent, &renamed).is_err());
        drop(app);
        assert!(fs::rename(&parent, &renamed).is_err());
        drop(runner);
        fs::rename(&parent, &renamed).unwrap();
        assert_eq!(fs::read(renamed.join("unrelated.txt")).unwrap(), b"sibling");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn metadata_check_can_inspect_the_live_update_lock() {
        let root = std::env::temp_dir().join(format!("switchenv-lock-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let path = root.join("lock");
        let lock = OpenOptions::new()
            .write(true)
            .read(true)
            .share_mode(0)
            .create_new(true)
            .open(&path)
            .unwrap();
        let file = OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&path)
            .unwrap();
        assert!(file.metadata().unwrap().is_file());
        drop(file);
        drop(lock);
        fs::remove_dir_all(root).unwrap();
    }
}

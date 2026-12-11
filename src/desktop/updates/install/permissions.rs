use std::ffi::c_void;
use std::fs;
use std::io;
use std::os::windows::fs::MetadataExt;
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
    DELETE, FILE_APPEND_DATA, FILE_ATTRIBUTE_REPARSE_POINT, FILE_DELETE_CHILD,
    FILE_WRITE_ATTRIBUTES, FILE_WRITE_DATA, FILE_WRITE_EA, WRITE_DAC, WRITE_OWNER,
};

const RESERVED: u32 =
    GENERIC_ALL | GENERIC_WRITE | DELETE | WRITE_DAC | WRITE_OWNER | FILE_DELETE_CHILD;
const WRITE: u32 =
    RESERVED | FILE_WRITE_DATA | FILE_APPEND_DATA | FILE_WRITE_EA | FILE_WRITE_ATTRIBUTES;
const TRUSTED_INSTALLER: &str = "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";

struct LocalMemory(*mut c_void);

impl Drop for LocalMemory {
    fn drop(&mut self) {
        unsafe { LocalFree(self.0) };
    }
}

pub(super) fn check(executable: &Path, scratch: &Path) -> io::Result<()> {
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
    let install = executable.parent().ok_or_else(|| unsafe_path(executable))?;
    for ancestor in install.ancestors().filter(|part| part.has_root()) {
        check_acl(
            ancestor,
            if ancestor == install { WRITE } else { RESERVED },
            trusted_installer.0,
        )?;
    }
    if executable.try_exists()? {
        check_acl(executable, WRITE, trusted_installer.0)?;
    }
    if scratch.try_exists()? {
        check_acl(scratch, WRITE, trusted_installer.0)?;
        for item in fs::read_dir(scratch)? {
            check_acl(&item?.path(), WRITE, trusted_installer.0)?;
        }
    }
    Ok(())
}

fn unsafe_path(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!(
            "自动更新要求程序及其安装路径由管理员控制。请检查 {} 的权限、所有者和重解析点。",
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

fn check_acl(path: &Path, write_mask: u32, installer: PSID) -> io::Result<()> {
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
                if ace.Mask & write_mask != 0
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

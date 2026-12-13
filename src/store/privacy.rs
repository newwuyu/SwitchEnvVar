use std::fs::{self, OpenOptions};
use std::io;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo, SE_FILE_OBJECT,
};
use windows_sys::Win32::Security::{
    ACL, DACL_SECURITY_INFORMATION, GetSecurityDescriptorControl, GetSecurityDescriptorDacl,
    PSECURITY_DESCRIPTOR, SE_DACL_PROTECTED, SetKernelObjectSecurity,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, READ_CONTROL, WRITE_DAC,
};

use super::ensure_single_file;

struct Descriptor(PSECURITY_DESCRIPTOR);

impl Drop for Descriptor {
    fn drop(&mut self) {
        unsafe { LocalFree(self.0) };
    }
}

pub(super) fn check_directory(path: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_dir() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::other("配置和备份目录不能是重解析点。"));
    }
    Ok(())
}

#[cfg(feature = "windows-integration")]
fn is_backup(name: &str) -> bool {
    name.as_bytes().get(..16).is_some_and(|stamp| {
        stamp.iter().enumerate().all(|(i, byte)| {
            if matches!(i, 8 | 15) {
                *byte == b'-'
            } else {
                byte.is_ascii_digit()
            }
        })
    }) && [".json", ".json.bak", ".json.tmp"]
        .iter()
        .any(|end| name.ends_with(end))
}

#[cfg(feature = "windows-integration")]
fn dedicated(root: &Path, backups: bool) -> io::Result<bool> {
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let kind = entry.file_type()?;
        if !backups && name == "backups" && kind.is_dir() {
            check_directory(&entry.path())?;
            if !dedicated(&entry.path(), true)? {
                return Ok(false);
            }
        } else if !kind.is_file()
            || !(if backups {
                is_backup(&name)
            } else {
                name == ".switchenv.lock"
                    || ["state.json", "pending.json", "settings.json"]
                        .iter()
                        .any(|base| {
                            name.strip_prefix(base)
                                .is_some_and(|s| matches!(s, "" | ".bak" | ".tmp"))
                        })
            })
        {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Private application data is writable by its account, administrators and SYSTEM only.
pub(super) struct PrivateFiles {
    sddl: Vec<u16>,
}

impl PrivateFiles {
    #[cfg(feature = "windows-integration")]
    pub(super) fn new(sid: &str) -> io::Result<Self> {
        if !sid.starts_with("S-1-")
            || !sid[4..]
                .bytes()
                .all(|byte| byte.is_ascii_digit() || byte == b'-')
        {
            return Err(io::Error::other("配置账号标识无效。"));
        }
        Ok(Self {
            sddl: format!("D:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;0x13019f;;;{sid})")
                .encode_utf16()
                .chain([0])
                .collect(),
        })
    }

    #[cfg(feature = "windows-integration")]
    pub(super) fn prepare_data(root: &Path, sid: &str) -> io::Result<()> {
        let files = Self::new(sid)?;
        // Directory owners need to create and replace data, not to change the
        // installation ACL. Do not propagate changes to existing unrelated files.
        let dirs = Self {
            sddl: format!("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;;0x1200af;;;{sid})(A;OICIIO;0x1301bf;;;{sid})")
                .encode_utf16().chain([0]).collect(),
        };
        check_directory(root)?;
        // Windows can change inheritance flags on children even for a DACL
        // written through a directory handle. Never do this in a shared tree.
        if dedicated(root, false)? {
            // Provision both now so switching back from an administrator
            // session never needs elevation just to create a backup.
            std::fs::create_dir_all(root.join("backups"))?;
            for dir in [root.to_owned(), root.join("backups")] {
                if dir.try_exists()? {
                    check_directory(&dir)?;
                    dirs.protect(&dir, true)?;
                }
            }
        }
        let lock = root.join(".switchenv.lock");
        if !lock.try_exists()? {
            drop(std::fs::File::create_new(&lock)?);
        }
        files.protect_file(&lock)?;
        Ok(())
    }

    #[cfg(feature = "windows-integration")]
    pub(super) fn protect_existing(&self, root: &Path) -> io::Result<()> {
        check_directory(root)?;
        for name in ["state.json", "pending.json", "settings.json"] {
            for suffix in ["", ".bak", ".tmp"] {
                let path = root.join(format!("{name}{suffix}"));
                if path.try_exists()? {
                    self.protect_file(&path)?;
                }
            }
        }
        let backups = root.join("backups");
        if backups.try_exists()? {
            check_directory(&backups)?;
            for entry in fs::read_dir(backups)? {
                let entry = entry?;
                let name = entry.file_name();
                let name = name.to_string_lossy();
                // A custom --data-dir can contain unrelated documents.
                if is_backup(&name) {
                    self.protect_file(&entry.path())?;
                }
            }
        }
        Ok(())
    }

    pub(super) fn protect_file(&self, path: &Path) -> io::Result<()> {
        self.protect(path, false)
    }

    fn protect(&self, path: &Path, directory: bool) -> io::Result<()> {
        let open = |access| {
            let file = OpenOptions::new()
                .access_mode(access | FILE_READ_ATTRIBUTES)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .custom_flags(
                    FILE_FLAG_OPEN_REPARSE_POINT
                        | if directory {
                            FILE_FLAG_BACKUP_SEMANTICS
                        } else {
                            0
                        },
                )
                .open(path)?;
            if directory {
                let info = file.metadata()?;
                if !info.is_dir() || info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                    return Err(io::Error::other("不能修改链接目录的权限。"));
                }
            } else {
                ensure_single_file(&file)?;
            }
            Ok(file)
        };
        let file = open(READ_CONTROL)?;
        let mut policy = null_mut();
        let mut acl = null_mut();
        let mut present = 0;
        let mut defaulted = 0;
        // Both ACL pointers are borrowed from the corresponding descriptors.
        unsafe {
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(
                self.sddl.as_ptr(),
                1,
                &mut policy,
                null_mut(),
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            let policy = Descriptor(policy);
            if GetSecurityDescriptorDacl(policy.0, &mut present, &mut acl, &mut defaulted) == 0
                || present == 0
                || acl.is_null()
            {
                return Err(io::Error::other("无法生成私人数据的访问规则。"));
            }
            if matches_policy(&file, &*acl)? {
                return Ok(());
            }
            // Reopening for WRITE_DAC is only necessary during creation or upgrade.
            let writable = open(READ_CONTROL | WRITE_DAC)?;
            if SetKernelObjectSecurity(
                writable.as_raw_handle(),
                DACL_SECURITY_INFORMATION,
                policy.0,
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            if !matches_policy(&writable, &*acl)? {
                return Err(io::Error::other(
                    "无法确认私人数据的读取权限，请检查文件系统和访问规则。",
                ));
            }
        }
        Ok(())
    }
}

fn matches_policy(file: &fs::File, expected: &ACL) -> io::Result<bool> {
    let mut current = null_mut();
    let mut acl = null_mut();
    unsafe {
        let status = GetSecurityInfo(
            file.as_raw_handle(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            &mut acl,
            null_mut(),
            &mut current,
        );
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        let current = Descriptor(current);
        let mut control = 0;
        let mut revision = 0;
        if GetSecurityDescriptorControl(current.0, &mut control, &mut revision) == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(control & SE_DACL_PROTECTED != 0
            && !acl.is_null()
            && acl_bytes(expected) == acl_bytes(&*acl))
    }
}

// SAFETY: callers must pass an ACL borrowed from a live Windows security descriptor.
unsafe fn acl_bytes(acl: &ACL) -> &[u8] {
    unsafe { std::slice::from_raw_parts((acl as *const ACL).cast(), usize::from(acl.AclSize)) }
}

#[cfg(all(test, feature = "windows-integration"))]
mod tests {
    use super::*;
    use crate::{domain::State, engine::Store, store::FileStore};
    use windows_sys::Win32::Security::Authorization::{
        ConvertSecurityDescriptorToStringSecurityDescriptorW, ConvertStringSidToSidW,
    };
    use windows_sys::Win32::Security::{ACCESS_ALLOWED_ACE, ACE_HEADER, EqualSid, GetAce};
    use windows_sys::Win32::Storage::FileSystem::FILE_ALL_ACCESS;

    fn permissions(path: &Path) -> String {
        let file = fs::File::open(path).unwrap();
        unsafe {
            let mut descriptor = null_mut();
            assert_eq!(
                GetSecurityInfo(
                    file.as_raw_handle(),
                    SE_FILE_OBJECT,
                    DACL_SECURITY_INFORMATION,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    &mut descriptor
                ),
                0
            );
            let descriptor = Descriptor(descriptor);
            let mut text = null_mut();
            let mut size = 0;
            assert_ne!(
                ConvertSecurityDescriptorToStringSecurityDescriptorW(
                    descriptor.0,
                    1,
                    DACL_SECURITY_INFORMATION,
                    &mut text,
                    &mut size,
                ),
                0
            );
            let string = String::from_utf16_lossy(std::slice::from_raw_parts(text, size as usize));
            LocalFree(text.cast());
            string
        }
    }

    fn assert_private_access(path: &Path, current_sid: &str) {
        let file = fs::File::open(path).unwrap();
        let mut acl = null_mut();
        let mut descriptor = null_mut();
        // SDDL may abbreviate the runner account. Check the binary SIDs and
        // the access mask of each ACE independently of its textual alias.
        unsafe {
            assert_eq!(
                GetSecurityInfo(
                    file.as_raw_handle(),
                    SE_FILE_OBJECT,
                    DACL_SECURITY_INFORMATION,
                    null_mut(),
                    null_mut(),
                    &mut acl,
                    null_mut(),
                    &mut descriptor,
                ),
                0
            );
            let descriptor = Descriptor(descriptor);
            let mut control = 0;
            let mut revision = 0;
            assert_ne!(
                GetSecurityDescriptorControl(descriptor.0, &mut control, &mut revision),
                0
            );
            assert_ne!(control & SE_DACL_PROTECTED, 0);
            assert!(!acl.is_null());
            assert_eq!((*acl).AceCount, 3);
            for (sid, rights) in [
                ("S-1-5-18", FILE_ALL_ACCESS),
                ("S-1-5-32-544", FILE_ALL_ACCESS),
                (current_sid, 0x13019f),
            ] {
                let wide: Vec<u16> = sid.encode_utf16().chain([0]).collect();
                let mut expected = null_mut();
                assert_ne!(ConvertStringSidToSidW(wide.as_ptr(), &mut expected), 0);
                let expected = Descriptor(expected);
                let mut matches = 0;
                for index in 0..u32::from((*acl).AceCount) {
                    let mut raw = null_mut();
                    assert_ne!(GetAce(acl, index, &mut raw), 0);
                    let header = &*raw.cast::<ACE_HEADER>();
                    assert_eq!(header.AceType, 0, "expected an access-allowed ACE");
                    assert_eq!(header.AceFlags, 0, "expected direct file permissions");
                    let ace = &*raw.cast::<ACCESS_ALLOWED_ACE>();
                    if EqualSid(expected.0, (&raw const ace.SidStart).cast_mut().cast()) != 0
                        && ace.Mask == rights
                    {
                        matches += 1;
                    }
                }
                assert_eq!(matches, 1, "missing or duplicate private-file permission");
            }
        }
    }

    #[test]
    #[ignore = "requires a Windows filesystem that permits changing file ACLs"]
    fn safety_private_files_upgrade_dedicated_data_and_reopen() {
        let sid = crate::desktop::windows_sid().unwrap();
        let root = std::env::temp_dir().join(format!("switchenv-v5-{}", uuid::Uuid::new_v4()));
        let mut store = FileStore::open(&root).unwrap();
        let data = root.join("state.json");
        let lock = root.join(".switchenv.lock");
        let backups = root.join("backups");
        fs::create_dir(&backups).unwrap();
        let backup = backups.join("20261211-110000-legacy.json");
        fs::write(&backup, b"{}").unwrap();
        store.save(&State::default()).unwrap();
        let original = fs::read(&data).unwrap();
        let old = PrivateFiles {
            sddl: format!("D:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;FR;;;{sid})")
                .encode_utf16()
                .chain([0])
                .collect(),
        };
        old.protect_file(&data).unwrap();
        for _ in 0..2 {
            store.prepare_adjacent_data(&sid).unwrap();
            store
                .protect_user_files(&sid, &store.load().unwrap())
                .unwrap();
            let _guard = store.lock_writes().unwrap();
            store.save(&store.load().unwrap()).unwrap();
        }
        assert_eq!(fs::read(&data).unwrap(), original);
        for file in [&data, &lock, &backup] {
            assert_private_access(file, &sid);
        }
        let cleanup = PrivateFiles {
            sddl: format!("D:P(A;;FA;;;{sid})")
                .encode_utf16()
                .chain([0])
                .collect(),
        };
        cleanup.protect(&backups, true).unwrap();
        cleanup.protect(&root, true).unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[ignore = "requires a Windows filesystem that permits changing file ACLs"]
    fn safety_private_files_limit_existing_and_new_data_without_changing_unrelated_files() {
        let sid = crate::desktop::windows_sid().unwrap();
        let root = std::env::temp_dir().join(format!("switchenv-acl-{}", uuid::Uuid::new_v4()));
        let mut store = FileStore::open(&root).unwrap();
        let backups = root.join("backups");
        fs::create_dir(&backups).unwrap();
        let unrelated = backups.join("other.json");
        fs::write(&unrelated, "{}").unwrap();
        let original = permissions(&unrelated);
        let backup = backups.join("20261210-120000-original.json");
        fs::write(&backup, "{}").unwrap();
        let state = State::default();
        store.prepare_adjacent_data(&sid).unwrap();
        store.protect_user_files(&sid, &state).unwrap();
        store.prepare_adjacent_data(&sid).unwrap();
        store.protect_user_files(&sid, &state).unwrap();
        store
            .save_preferences(
                Default::default(),
                crate::store::Preferences { always_admin: true },
            )
            .unwrap();
        assert_private_access(&root.join("settings.json"), &sid);
        store.save(&state).unwrap();
        let path = root.join("state.json");
        assert_eq!(store.load().unwrap(), state);
        assert_eq!(permissions(&unrelated), original);
        for file in [&backup, &path] {
            assert_private_access(file, &sid);
            // The file owner may still reset its own test files.
            let cleanup = PrivateFiles {
                sddl: format!("D:P(A;;FA;;;{sid})")
                    .encode_utf16()
                    .chain([0])
                    .collect(),
            };
            cleanup.protect_file(file).unwrap();
        }
        fs::remove_dir_all(root).unwrap();
    }
}

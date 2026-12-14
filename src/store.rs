mod privacy;

use std::cell::Cell;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;

use serde::{Serialize, de::DeserializeOwned};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
    GetFileInformationByHandle, MOVEFILE_WRITE_THROUGH, MoveFileExW, ReplaceFileW,
};

use crate::domain::{Pending, Profile, Result, State, conflict, invalid, invariant_uppercase};
use crate::engine::Store;

#[cfg(feature = "windows-integration")]
#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct Preferences {
    pub always_admin: bool,
}

pub struct FileStore {
    root: PathBuf,
    state_seen: Cell<bool>,
    private_files: Option<privacy::PrivateFiles>,
}

impl FileStore {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let root = std::path::absolute(path)?;
        fs::create_dir_all(&root)?;
        let state_seen = Cell::new(root.join("state.json").try_exists()?);
        Ok(Self {
            root,
            state_seen,
            private_files: None,
        })
    }

    #[cfg(feature = "windows-integration")]
    pub(crate) fn protect_user_files(&mut self, sid: &str, state: &State) -> Result<()> {
        if state
            .user_sid
            .as_deref()
            .is_some_and(|owner| !owner.eq_ignore_ascii_case(sid))
        {
            return Err(invalid("此数据目录属于另一 Windows 账号。"));
        }
        let _guard = self.lock_writes()?;
        self.require_current(state)?;
        let policy = privacy::PrivateFiles::new(sid)?;
        policy.protect_existing(&self.root)?;
        self.private_files = Some(policy);
        Ok(())
    }

    #[cfg(feature = "windows-integration")]
    pub(crate) fn prepare_adjacent_data(&self, sid: &str) -> Result<()> {
        privacy::PrivateFiles::prepare_data(&self.root, sid)?;
        Ok(())
    }

    #[cfg(feature = "windows-integration")]
    pub(crate) fn preferences(&self) -> Result<Preferences> {
        Ok(read_json(&self.root.join("settings.json"))?.unwrap_or_default())
    }

    #[cfg(feature = "windows-integration")]
    pub(crate) fn save_preferences(&self, expected: Preferences, next: Preferences) -> Result<()> {
        let _lock = self.lock_writes()?;
        if self.preferences()? != expected {
            return Err(conflict("启动设置已发生变化，请重新打开设置。"));
        }
        self.write_internal(&self.root.join("settings.json"), &next)
    }

    fn write_internal(&self, path: &Path, value: &impl Serialize) -> Result<()> {
        write_with_policy(path, value, self.private_files.as_ref())
    }

    pub fn export_profiles(&self, path: &Path, source: &State) -> Result<()> {
        self.export_selection(path, source.profiles.clone())
    }

    pub(crate) fn export_selection(&self, path: &Path, profiles: Vec<Profile>) -> Result<()> {
        self.check_export_path(path)?;
        self.check_export_path(&with_suffix(path, ".bak"))?;
        if profiles.is_empty() {
            return Err(invalid("请至少选择一个配置组。"));
        }
        let mut exported = State::default();
        exported.profiles = profiles;
        write_json(path, &exported)
    }

    fn check_export_path(&self, path: &Path) -> Result<()> {
        let reserved = || invalid("请将配置组导出到其他文件，不能覆盖程序的状态、恢复日志或备份。");
        let path = std::path::absolute(path)?;
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(reserved)?;
        if name.contains(':') || name.ends_with([' ', '.']) {
            return Err(reserved());
        }
        let resolved = match fs::symlink_metadata(&path) {
            Ok(metadata) => {
                if !metadata.is_file()
                    || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
                {
                    return Err(reserved());
                }
                ensure_single_file(&File::open(&path)?)?;
                fs::canonicalize(&path)?
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                fs::canonicalize(path.parent().ok_or_else(reserved)?)?.join(name)
            }
            Err(error) => return Err(error.into()),
        };
        let root = invariant_uppercase(&fs::canonicalize(&self.root)?.to_string_lossy());
        let target = PathBuf::from(invariant_uppercase(&resolved.to_string_lossy()));
        if let Ok(relative) = target.strip_prefix(root)
            && let Some(component) = relative.iter().next()
        {
            let first = component.to_string_lossy();
            if first == "BACKUPS"
                || first == ".SWITCHENV.LOCK"
                || first.starts_with(".SWITCHENV-") && first.ends_with(".TMP")
                || [
                    "STATE.JSON",
                    "PENDING.JSON",
                    "SETTINGS.JSON",
                    "MOCK-ENVIRONMENT.JSON",
                ]
                .iter()
                .any(|&reserved| {
                    first == reserved
                        || first
                            .strip_prefix(reserved)
                            .is_some_and(|suffix| suffix.starts_with('.'))
                })
            {
                return Err(reserved());
            }
        }
        Ok(())
    }

    pub fn import_profiles(&self, path: &Path, state: &State) -> Result<State> {
        let imported = read_state(path)?.ok_or_else(|| invalid("找不到要导入的配置组文件。"))?;
        if imported.profiles.len() > 200 {
            return Err(invalid("单次最多导入 200 个配置组。"));
        }
        let mut next = state.clone();
        for mut profile in imported.profiles {
            profile.validate_entries()?;
            profile.id = uuid::Uuid::new_v4().simple().to_string();
            if next
                .profiles
                .iter()
                .any(|existing| existing.name == profile.name)
            {
                profile.name.push_str("（导入）");
            }
            next.profiles.push(profile);
        }
        Ok(next)
    }
}

impl Store for FileStore {
    fn lock_writes(&self) -> Result<impl Sized + use<>> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(self.root.join(".switchenv.lock"))
            .map_err(|error| match error.raw_os_error() {
                Some(32) => conflict("另一个实例正在保存配置，请稍后刷新。"),
                _ => error.into(),
            })?;
        ensure_single_file(&file)?;
        Ok(file)
    }

    fn require_current(&self, expected: &State) -> Result<()> {
        let matches = match read_state(&self.root.join("state.json"))? {
            Some(current) => current == *expected,
            None => !self.state_seen.get(),
        };
        if !matches {
            return Err(conflict(
                "磁盘上的配置已变化，已取消本次保存。请刷新后重新预览。",
            ));
        }
        Ok(())
    }

    fn load(&self) -> Result<State> {
        match read_state(&self.root.join("state.json"))? {
            Some(state) => {
                self.state_seen.set(true);
                Ok(state)
            }
            None if self.state_seen.get() => Err(conflict("找不到原有状态文件，已停止修改。")),
            None => Ok(State::default()),
        }
    }

    fn save(&mut self, state: &State) -> Result<()> {
        self.write_internal(&self.root.join("state.json"), state)?;
        self.state_seen.set(true);
        Ok(())
    }

    fn load_pending(&self) -> Result<Option<Pending>> {
        let pending: Option<Pending> = read_json(&self.root.join("pending.json"))?;
        Ok(pending)
    }

    fn save_pending(&mut self, pending: &Pending) -> Result<()> {
        self.write_internal(&self.root.join("pending.json"), pending)?;
        let backups = self.root.join("backups");
        fs::create_dir_all(&backups)?;
        privacy::check_directory(&backups)?;
        let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
        self.write_internal(
            &backups.join(format!("{stamp}-{}.json", pending.transaction.id)),
            pending,
        )
    }

    fn clear_pending(&mut self) -> Result<()> {
        match fs::remove_file(self.root.join("pending.json")) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }
}

fn ensure_single_file(file: &File) -> io::Result<()> {
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if info.nNumberOfLinks != 1 || info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::other("无法安全写入链接文件，请使用独立文件。"));
    }
    Ok(())
}

fn read_state(path: &Path) -> Result<Option<State>> {
    let mut state: Option<State> = read_json(path)?;
    if let Some(state) = &mut state {
        state.normalize()?;
    }
    Ok(state)
}

pub(crate) fn read_json<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    match File::open(path) {
        Ok(file) => Ok(Some(serde_json::from_reader(BufReader::new(file))?)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut value = path.as_os_str().to_owned();
    value.push(suffix);
    value.into()
}

fn wide_path(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}

pub(crate) fn write_json(path: &Path, value: &impl Serialize) -> Result<()> {
    write_with_policy(path, value, None)
}

fn write_with_policy(
    path: &Path,
    value: &impl Serialize,
    policy: Option<&privacy::PrivateFiles>,
) -> Result<()> {
    let path = std::path::absolute(path)?;
    let parent = fs::canonicalize(
        path.parent()
            .ok_or_else(|| invalid("保存路径缺少父目录。"))?,
    )?;
    let path = parent.join(path.file_name().ok_or_else(|| invalid("请输入文件名。"))?);
    let temporary = parent.join(format!(".switchenv-{}.tmp", uuid::Uuid::new_v4().simple()));
    let file = File::create_new(&temporary)?;
    let result = (|| {
        if let Some(policy) = policy {
            policy.protect_file(&temporary)?;
        }
        replace_json(&path, &temporary, file, value)
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

fn replace_json(path: &Path, temporary: &Path, file: File, value: &impl Serialize) -> Result<()> {
    let backup = with_suffix(path, ".bak");
    serde_json::to_writer(&file, value)?;
    file.sync_all()?;
    drop(file);

    let temporary = wide_path(temporary);
    let backup = wide_path(&backup);
    let destination = wide_path(path);
    let replaced = unsafe {
        ReplaceFileW(
            destination.as_ptr(),
            temporary.as_ptr(),
            backup.as_ptr(),
            0,
            null_mut(),
            null_mut(),
        )
    };
    if replaced == 0 {
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::NotFound || path.try_exists()? {
            return Err(error.into());
        }
        // The first write has no previous state to replace or back up.
        if unsafe {
            MoveFileExW(
                temporary.as_ptr(),
                destination.as_ptr(),
                MOVEFILE_WRITE_THROUGH,
            )
        } == 0
        {
            return Err(io::Error::last_os_error().into());
        }
    }
    Ok(())
}

#[cfg(all(test, feature = "windows-integration"))]
mod preference_tests {
    use super::*;
    #[test]
    fn run_level_is_separate_from_legacy_state_and_protected_from_exports() {
        let dir = std::env::temp_dir().join(format!("switchenv-prefs-{}", uuid::Uuid::new_v4()));
        let store = FileStore::open(&dir).unwrap();
        let on = Preferences { always_admin: true };
        let off = Preferences::default();
        assert_eq!(store.preferences().unwrap(), off);
        assert!(!dir.join("settings.json").exists());
        store.save_preferences(off, on).unwrap();
        assert_eq!(FileStore::open(&dir).unwrap().preferences().unwrap(), on);
        assert!(store.save_preferences(off, off).is_err());
        assert!(!dir.join("state.json").exists());
        assert!(
            store
                .export_profiles(&dir.join("settings.json"), &State::default())
                .is_err()
        );
        store.save_preferences(on, off).unwrap();
        assert_eq!(store.preferences().unwrap(), off);
        fs::remove_dir_all(dir).unwrap();
    }
}

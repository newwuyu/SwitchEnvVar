use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;

use serde::{Serialize, de::DeserializeOwned};
use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_WRITE_THROUGH, MoveFileExW, ReplaceFileW};

use crate::domain::{Pending, Result, State, invalid};
use crate::engine::Store;

pub struct FileStore {
    root: PathBuf,
}

impl FileStore {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let root = std::path::absolute(path)?;
        fs::create_dir_all(&root)?;
        Ok(Self { root })
    }

    pub fn export_profiles(&self, path: &Path, source: &State) -> Result<()> {
        let mut exported = State::default();
        exported.profiles.clone_from(&source.profiles);
        write_json(path, &exported)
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
    fn load(&self) -> Result<State> {
        read_state(&self.root.join("state.json")).map(Option::unwrap_or_default)
    }

    fn save(&mut self, state: &State) -> Result<()> {
        write_json(&self.root.join("state.json"), state)
    }

    fn load_pending(&self) -> Result<Option<Pending>> {
        let pending: Option<Pending> = read_json(&self.root.join("pending.json"))?;
        Ok(pending)
    }

    fn save_pending(&mut self, pending: &Pending) -> Result<()> {
        write_json(&self.root.join("pending.json"), pending)?;
        let backups = self.root.join("backups");
        fs::create_dir_all(&backups)?;
        let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
        write_json(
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
    let temporary = with_suffix(path, ".tmp");
    let backup = with_suffix(path, ".bak");
    let file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(&temporary)?;
    serde_json::to_writer(&file, value)?;
    file.sync_all()?;
    drop(file);

    let temporary = wide_path(&temporary);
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

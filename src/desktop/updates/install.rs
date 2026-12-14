mod permissions;

use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus};
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};

use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use windows_sys::Win32::Foundation::{ERROR_INVALID_PARAMETER, WAIT_OBJECT_0};
use windows_sys::Win32::Storage::FileSystem::{
    MOVEFILE_WRITE_THROUGH, MoveFileExW, ReplaceFileW, SYNCHRONIZE,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW, WaitForSingleObject,
};

use super::package::{MANIFEST, PAYLOAD, Package, SIGNATURE};
use crate::desktop::native;
use crate::domain::{Result, invalid};
use crate::store::{read_json, write_json};

// Before 0.5.2 this was the only possible target. New updates use the actual
// process image, never a release asset name or an arbitrary path argument.
const LEGACY_APPLICATION: &str = "SwitchEnv.exe";
const DIRECTORY: &str = ".switchenv-update";
const RUNNER: &str = "runner.exe";
const JOURNAL: &str = "transaction.json";
const BACKUP: &str = "previous.exe";
const REPORT: &str = "result.txt";
const TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Serialize, Deserialize)]
struct Journal {
    #[serde(default)]
    application: Option<String>,
    previous_sha256: String,
    next_sha256: String,
    #[serde(default)]
    handoff: Option<uuid::Uuid>,
    #[serde(default)]
    runner_ack: bool,
}

struct Layout {
    executable: PathBuf,
    scratch: PathBuf,
}

impl Layout {
    fn for_application(executable: &Path) -> io::Result<Self> {
        let folder = executable.parent().ok_or_else(unsupported_path)?;
        if !executable.is_absolute()
            || !executable
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
            || executable
                .file_name()
                .is_none_or(|name| name.encode_wide().any(|c| c == b':' as u16))
            || folder
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case(DIRECTORY))
        {
            return Err(unsupported_path());
        }
        Ok(Self {
            executable: executable.to_owned(),
            scratch: folder.join(DIRECTORY),
        })
    }

    fn for_runner(runner: &Path, application: &Path) -> io::Result<Self> {
        let layout = Self::for_application(application)?;
        if runner != layout.scratch.join(RUNNER) {
            return Err(io::Error::other("更新助手与运行中的程序不在同一安装目录。"));
        }
        Ok(layout)
    }

    fn application_name(&self) -> io::Result<&str> {
        self.executable
            .file_name()
            .and_then(OsStr::to_str)
            .ok_or_else(unsupported_path)
    }

    fn check_target(&self, journal: &Journal) -> io::Result<()> {
        // Only compare the name. Never use a journal field to construct a path.
        let recorded = journal.application.as_deref().unwrap_or(LEGACY_APPLICATION);
        if !self.application_name()?.eq_ignore_ascii_case(recorded) {
            return Err(io::Error::other(
                "上次更新属于另一程序文件，请从原文件启动以完成恢复。",
            ));
        }
        Ok(())
    }

    fn lock(&self) -> io::Result<File> {
        OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .open(self.scratch.join("lock"))
    }

    fn trusted(&self, fixture: bool) -> io::Result<permissions::PinnedPath> {
        if fixture && cfg!(feature = "update-test") && !crate::desktop::native::is_elevated() {
            return permissions::PinnedPath::for_directory(
                self.executable.parent().ok_or_else(unsupported_path)?,
            );
        }
        permissions::check(&self.executable, Some(&self.scratch))
    }
}

pub(in crate::desktop) fn pin_data_setup(executable: &Path) -> io::Result<impl Sized> {
    permissions::check(executable, None)
}

pub(in crate::desktop) fn pin_installation(executable: &Path) -> io::Result<impl Sized> {
    native::installation::require_installed(executable)?;
    Layout::for_application(executable)?.trusted(false)
}

fn unsupported_path() -> io::Error {
    io::Error::other("无法确认正在运行的 EXE 路径，请从安装目录中的主程序启动。")
}

pub(super) fn preflight(data: &Path) -> io::Result<()> {
    let layout = Layout::for_application(&std::env::current_exe()?)?;
    native::installation::require_installed(&layout.executable)?;
    if !native::is_elevated() {
        // The elevated copy will validate and write its own protected work area.
        // Checking that area here could hide the UAC action from a read-only user.
        let _guard = permissions::check(&layout.executable, None)?;
        return match check_data(data) {
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => Ok(()),
            result => result,
        };
    }
    let _guard = layout.trusted(false)?;
    check_data(data)?;
    if layout.scratch.join(JOURNAL).try_exists()? {
        return Err(io::Error::other("上次更新仍需恢复，请重新启动程序。"));
    }
    Ok(())
}

pub(super) fn stage(
    version: &Version,
    package: &Package,
    data: &Path,
    fixture: bool,
) -> Result<()> {
    package.verify(version)?;
    let layout = Layout::for_application(&std::env::current_exe()?)?;
    if !fixture {
        native::installation::require_installed(&layout.executable)?;
    }
    if !fixture && !native::is_elevated() {
        return stage_with_consent(&layout, version, package, data);
    }
    stage_verified(&layout, version, package, data, fixture, std::process::id())
}

fn stage_with_consent(
    layout: &Layout,
    version: &Version,
    package: &Package,
    data: &Path,
) -> Result<()> {
    let _guard = permissions::check(&layout.executable, None)?;
    let token = uuid::Uuid::new_v4();
    let directory = transfer_directory(token);
    fs::create_dir(&directory)?;
    // Only signed data crosses the elevation boundary. Never run a program
    // from this user-writable transfer folder or trust it after the UAC prompt.
    let result = (|| {
        for (name, bytes) in package.files() {
            File::create_new(directory.join(name))?.write_all(bytes)?;
        }
        native::authorize_update(
            &layout.executable,
            &[
                "--update-authorize".into(),
                native::windows_sid()?,
                std::process::id().to_string(),
                version.to_string(),
                data.to_str().ok_or_else(unsupported_path)?.to_owned(),
                token.to_string(),
            ],
        )
    })();
    for name in [MANIFEST, SIGNATURE, PAYLOAD] {
        let _ = fs::remove_file(directory.join(name));
    }
    let _ = fs::remove_dir(directory);
    result
}

fn transfer_directory(token: uuid::Uuid) -> PathBuf {
    std::env::temp_dir().join(format!("SwitchEnvVar-package-{token}"))
}

fn elevated_stage(mut arguments: impl Iterator<Item = std::ffi::OsString>) -> Result<()> {
    if !native::is_elevated() || next_text(&mut arguments)? != native::windows_sid()? {
        return Err(invalid("请以当前 Windows 账号确认更新。"));
    }
    let parent = next_text(&mut arguments)?
        .parse::<u32>()
        .map_err(io::Error::other)?;
    let version = Version::parse(&next_text(&mut arguments)?).map_err(io::Error::other)?;
    let data = PathBuf::from(arguments.next().ok_or_else(unsupported_path)?);
    let token = uuid::Uuid::parse_str(&next_text(&mut arguments)?).map_err(io::Error::other)?;
    if !data.is_absolute() || arguments.next().is_some() || parent == 0 {
        return Err(unsupported_path().into());
    }
    let layout = Layout::for_application(&std::env::current_exe()?)?;
    native::installation::require_installed(&layout.executable)?;
    let package = Package::read(&transfer_directory(token))?;
    package.verify(&version)?;
    stage_verified(&layout, &version, &package, &data, false, parent)
}

fn stage_verified(
    layout: &Layout,
    version: &Version,
    package: &Package,
    data: &Path,
    fixture: bool,
    parent: u32,
) -> Result<()> {
    let _parent_guard = layout.trusted(fixture)?;
    check_data(data)?;
    fs::create_dir_all(&layout.scratch)?;
    let _guard = layout.trusted(fixture)?;
    let _lock = layout.lock()?;
    if layout.scratch.join(JOURNAL).try_exists()? {
        return Err(io::Error::other("上次更新仍需恢复。请先重新打开 SwitchEnvVar。").into());
    }
    for (file, bytes) in package.files() {
        flush(&layout.scratch.join(file), bytes)?;
    }
    let runner = layout.scratch.join(RUNNER);
    fs::copy(&layout.executable, &runner)?;
    let _verified = layout.trusted(fixture)?;
    let mut command = Command::new(runner);
    command
        .arg("--update-internal-apply")
        .arg(parent.to_string())
        .arg(data)
        .arg(version.to_string())
        .arg(if fixture { "fixture" } else { "live" });
    start_pinned_helper(layout, command)?;
    Ok(())
}

fn start_pinned_helper(layout: &Layout, mut command: Command) -> io::Result<()> {
    // Keep the parent's handles until the helper holds its own pins. The helper
    // signals *before* waiting for the write lock and for the old app to exit.
    let id = uuid::Uuid::new_v4();
    let marker = layout.scratch.join(format!("pinned-{id}"));
    let mut child = command.arg(id.to_string()).spawn()?;
    let result = wait_for_ready(&mut child, &marker);
    if result.is_err() && child.try_wait()?.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    let _ = fs::remove_file(marker);
    result
}

pub(in crate::desktop) fn check_interrupted(
    executable: &Path,
    data: &Path,
    fixture: bool,
) -> Result<bool> {
    let Ok(layout) = Layout::for_application(executable) else {
        return Ok(false);
    };
    if !layout.scratch.join(JOURNAL).try_exists()? {
        // An inactive update directory may have been copied together with a
        // portable installation. Only an active helper needs to delay startup.
        if layout.scratch.join("lock").try_exists()? {
            let lock = OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(layout.scratch.join("lock"));
            if matches!(lock, Err(ref error) if error.raw_os_error() == Some(32)) {
                return Ok(true);
            }
        }
        return Ok(false);
    }
    let _guard = layout.trusted(fixture)?;
    if !fixture && !native::is_elevated() {
        let journal: Journal =
            read_json(&layout.scratch.join(JOURNAL))?.ok_or_else(unsupported_path)?;
        layout.check_target(&journal)?;
        native::request_recovery(executable, data)?;
        return Ok(true);
    }
    let _lock = match layout.lock() {
        Ok(lock) => lock,
        Err(error) if error.raw_os_error() == Some(32) => return Ok(true),
        Err(error) => return Err(error.into()),
    };
    if !layout.scratch.join(JOURNAL).try_exists()? {
        return Ok(false);
    }
    let journal: Journal = read_json(&layout.scratch.join(JOURNAL))?
        .ok_or_else(|| io::Error::other("更新恢复记录已丢失。"))?;
    layout.check_target(&journal)?;
    let runner = layout.scratch.join(RUNNER);
    if hash(&runner)? != journal.previous_sha256 {
        return Err(io::Error::other("更新恢复程序与上次安装的程序不匹配。").into());
    }
    let mut command = Command::new(runner);
    command
        .arg("--update-internal-recover")
        .arg(std::process::id().to_string())
        .arg(data)
        .arg(if fixture { "fixture" } else { "live" });
    if journal.runner_ack {
        start_pinned_helper(&layout, command)?;
    } else {
        // Pre-0.4.2 recovery helpers do not understand the handshake argument.
        command.spawn()?;
    }
    Ok(true)
}

pub(in crate::desktop) fn startup_report(executable: &Path) -> Option<String> {
    let layout = Layout::for_application(executable).ok()?;
    if !layout.scratch.is_dir() || layout.scratch.join(JOURNAL).exists() {
        return None;
    }
    let _guard = layout.trusted(false).ok()?;
    let mut report = String::new();
    File::open(layout.scratch.join(REPORT))
        .ok()?
        .take(4097)
        .read_to_string(&mut report)
        .ok()?;
    (report.len() <= 4096).then_some(report)
}

pub(in crate::desktop) fn ready_marker(
    executable: &Path,
    handoff: uuid::Uuid,
    fixture: bool,
) -> io::Result<PathBuf> {
    let layout = Layout::for_application(executable)?;
    let _guard = layout.trusted(fixture)?;
    let journal: Journal = read_json(&layout.scratch.join(JOURNAL))
        .map_err(io::Error::other)?
        .ok_or_else(unsupported_path)?;
    layout.check_target(&journal)?;
    if journal.handoff != Some(handoff)
        || hash(executable)? != journal.next_sha256
        || !matches!(layout.lock(), Err(error) if error.raw_os_error() == Some(32))
    {
        return Err(io::Error::other("无法验证正在进行的更新。"));
    }
    Ok(layout.scratch.join(format!("ready-{handoff}")))
}

pub(in crate::desktop) fn wait_for_completion(executable: &Path, fixture: bool) -> io::Result<()> {
    let layout = Layout::for_application(executable)?;
    let _guard = layout.trusted(fixture)?;
    wait_for_lock(&layout)?;
    Ok(())
}

pub(in crate::desktop) fn dispatch() -> Option<Result<()>> {
    let mut arguments = std::env::args_os().skip(1);
    let flag = arguments.next()?;
    if flag == "--update-authorize" {
        return Some(elevated_stage(arguments));
    }
    if flag != "--update-internal-apply" && flag != "--update-internal-recover" {
        #[cfg(feature = "update-test")]
        if flag == "--update-fixture-install" {
            return Some(fixture_install(arguments));
        }
        return None;
    }
    Some((|| {
        let pid = next_text(&mut arguments)?
            .parse::<u32>()
            .map_err(io::Error::other)?;
        let data = PathBuf::from(arguments.next().ok_or_else(unsupported_path)?);
        let version = if flag == "--update-internal-apply" {
            Some(Version::parse(&next_text(&mut arguments)?).map_err(io::Error::other)?)
        } else {
            None
        };
        let fixture = match next_text(&mut arguments)?.as_str() {
            "live" if crate::desktop::native::is_elevated() => false,
            "fixture"
                if cfg!(feature = "update-test") && !crate::desktop::native::is_elevated() =>
            {
                true
            }
            _ => return Err(io::Error::other("更新助手的 Windows 权限不匹配。").into()),
        };
        let ack = arguments
            .next()
            .map(|arg| uuid::Uuid::parse_str(&arg.to_string_lossy()))
            .transpose()
            .map_err(io::Error::other)?;
        if arguments.next().is_some() || !data.is_absolute() || pid == 0 {
            return Err(unsupported_path().into());
        }
        // During the pin handshake the application is still alive, even across
        // UAC. Get the target from Windows and wait on that same process handle.
        let runner = std::env::current_exe()?;
        let legacy_recovery = ack.is_none() && version.is_none();
        let parent = open_parent(pid, legacy_recovery)?;
        let application = if legacy_recovery {
            runner
                .parent()
                .and_then(Path::parent)
                .ok_or_else(unsupported_path)?
                .join(LEGACY_APPLICATION)
        } else {
            process_image(parent.as_ref().ok_or_else(unsupported_path)?)?
        };
        let layout = Layout::for_runner(&runner, &application)?;
        if version.is_some() && !fixture {
            native::installation::require_installed(&layout.executable)?;
        }
        let _guard = layout.trusted(fixture)?;
        let runner_hash = hash(&runner)?;
        if version.is_some() {
            if hash(&layout.executable)? != runner_hash {
                return Err(invalid("更新助手与原程序不一致，已停止更新。"));
            }
        } else {
            let journal: Journal =
                read_json(&layout.scratch.join(JOURNAL))?.ok_or_else(unsupported_path)?;
            layout.check_target(&journal)?;
            if journal.previous_sha256 != runner_hash
                || (legacy_recovery && journal.application.is_some())
            {
                return Err(invalid("无法核实上次更新的恢复程序。"));
            }
        }
        if let Some(id) = ack {
            let marker = layout.scratch.join(format!("pinned-{id}"));
            File::create_new(marker)?.write_all(std::process::id().to_string().as_bytes())?;
        }
        run_helper(layout, parent, &data, version.as_ref(), fixture)
    })())
}

#[cfg(feature = "update-test")]
fn fixture_install(mut arguments: impl Iterator<Item = std::ffi::OsString>) -> Result<()> {
    if crate::desktop::native::is_elevated() {
        return Err(io::Error::other("更新测试只能使用普通用户令牌。").into());
    }
    let version = Version::parse(&next_text(&mut arguments)?).map_err(io::Error::other)?;
    let source = std::path::absolute(arguments.next().ok_or_else(unsupported_path)?)?;
    let data = std::path::absolute(arguments.next().ok_or_else(unsupported_path)?)?;
    stage(&version, &Package::read(&source)?, &data, true)
}

fn next_text(arguments: &mut impl Iterator<Item = std::ffi::OsString>) -> io::Result<String> {
    arguments
        .next()
        .and_then(|value| value.into_string().ok())
        .ok_or_else(unsupported_path)
}

fn run_helper(
    layout: Layout,
    parent: Option<OwnedHandle>,
    data: &Path,
    version: Option<&Version>,
    fixture: bool,
) -> Result<()> {
    let lock = wait_for_lock(&layout)?;
    if let Some(parent) = parent {
        wait_for_exit(&parent)?;
    }
    let journal = layout.scratch.join(JOURNAL);
    let outcome = match version {
        Some(version) => replace_and_probe(&layout, data, version, fixture),
        None => Err(io::Error::other("上一轮更新未完成。").into()),
    };
    let failed = outcome.is_err();
    let message = match outcome {
        Ok(()) => {
            let version = version.expect("installed version");
            if !fixture
                && native::installation::record_version(&layout.executable, &version.to_string())
                    .is_err()
            {
                format!("已更新到 v{version}。Windows 应用列表的版本号未能同步。")
            } else {
                format!("已更新到 v{version}。")
            }
        }
        Err(error) => {
            let recovered = if let Some(transaction) = read_json(&journal)? {
                restore(&layout, &transaction).map(|()| "已恢复上一版")
            } else {
                Ok("已保留原程序")
            };
            match recovered {
                Ok(description) => format!("更新失败，{description}。{error}"),
                Err(restore_error) => {
                    flush(
                        &layout.scratch.join(REPORT),
                        format!("更新失败，无法自动恢复。{error} {restore_error}").as_bytes(),
                    )?;
                    return Err(restore_error.into());
                }
            }
        }
    };
    match fs::remove_file(&journal) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    flush(&layout.scratch.join(REPORT), message.as_bytes())?;
    drop(lock);
    if failed {
        app_command(&layout, data, fixture)?.spawn()?;
        return Err(io::Error::other(message).into());
    }
    Ok(())
}

fn replace_and_probe(layout: &Layout, data: &Path, version: &Version, fixture: bool) -> Result<()> {
    if !fixture {
        native::installation::require_installed(&layout.executable)?;
    }
    check_data(data)?;
    let package = Package::read(&layout.scratch)?;
    package.verify(version)?;
    let backup = layout.scratch.join(BACKUP);
    fs::copy(&layout.executable, &backup)?;
    OpenOptions::new().write(true).open(&backup)?.sync_all()?;
    let handoff = uuid::Uuid::new_v4();
    let transaction = Journal {
        application: Some(layout.application_name()?.to_owned()),
        previous_sha256: hash(&backup)?,
        next_sha256: hex::encode(Sha256::digest(&package.executable)),
        handoff: Some(handoff),
        runner_ack: true,
    };
    write_json(&layout.scratch.join(JOURNAL), &transaction)?;
    let payload = layout.scratch.join(PAYLOAD);
    // The directory was checked before staging and again in the helper. Write the bytes
    // the helper just verified before handing the file to ReplaceFileW.
    flush(&payload, &package.executable)?;
    replace(&layout.executable, &payload)?;
    let mut child = app_command(layout, data, fixture)?
        .arg("--update-probe")
        .spawn()?;
    let status = wait_for_probe(&mut child)?;
    if !status.success() {
        return Err(io::Error::other(format!("新版启动检查退出（{}）。", status)).into());
    }
    let marker = layout.scratch.join(format!("ready-{handoff}"));
    let mut running = app_command(layout, data, fixture)?
        .arg("--update-handoff")
        .arg(handoff.to_string())
        .spawn()?;
    let ready = wait_for_ready(&mut running, &marker);
    let _ = fs::remove_file(&marker);
    if let Err(error) = ready {
        if running.try_wait()?.is_none() {
            running.kill()?;
            running.wait()?;
        }
        return Err(error.into());
    }
    Ok(())
}

fn wait_for_ready(child: &mut Child, marker: &Path) -> io::Result<()> {
    let deadline = Instant::now() + TIMEOUT;
    let expected = child.id().to_string();
    loop {
        if let Some(status) = child.try_wait()? {
            return Err(io::Error::other(format!(
                "新版未完成启动就已退出（{status}）。"
            )));
        }
        match fs::read_to_string(marker) {
            Ok(value) if value == expected => return Ok(()),
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        if Instant::now() >= deadline {
            return Err(io::Error::other("新版未在规定时间内完成启动。"));
        }
        std::thread::sleep(Duration::from_millis(80));
    }
}

fn check_data(data: &Path) -> io::Result<()> {
    if data.join("pending.json").try_exists()? {
        return Err(io::Error::other(
            "请先处理未完成的环境变量事务，再安装更新。",
        ));
    }
    if !data.join("state.json").is_file() {
        return Err(io::Error::other("找不到当前安装的配置数据。"));
    }
    Ok(())
}

fn app_command(layout: &Layout, data: &Path, fixture: bool) -> io::Result<Command> {
    let mut command = Command::new(&layout.executable);
    command.current_dir(layout.executable.parent().ok_or_else(unsupported_path)?);
    command
        .arg("--data-dir")
        .arg(data)
        .arg("--expected-user-sid")
        .arg(crate::desktop::native::windows_sid()?);
    if fixture {
        command.arg("--update-fixture").arg("--startup");
    }
    Ok(command)
}

fn restore(layout: &Layout, journal: &Journal) -> io::Result<()> {
    layout.check_target(journal)?;
    if layout.executable.try_exists()? {
        let running = hash(&layout.executable)?;
        if running == journal.previous_sha256 {
            return Ok(());
        }
        if running != journal.next_sha256 {
            return Err(io::Error::other(
                "安装目录中的程序已发生其他变更，已保留旧版备份。",
            ));
        }
    }
    let backup = layout.scratch.join(BACKUP);
    if hash(&backup)? != journal.previous_sha256 {
        return Err(io::Error::other("旧版备份的校验失败。"));
    }
    let restore = layout.scratch.join("restore.exe");
    fs::copy(backup, &restore)?;
    OpenOptions::new().write(true).open(&restore)?.sync_all()?;
    replace(&layout.executable, &restore)
}

fn replace(destination: &Path, replacement: &Path) -> io::Result<()> {
    let exists = destination.try_exists()?;
    let destination = wide(destination.as_os_str());
    let replacement = wide(replacement.as_os_str());
    let success = unsafe {
        if exists {
            ReplaceFileW(
                destination.as_ptr(),
                replacement.as_ptr(),
                null(),
                0,
                null_mut(),
                null_mut(),
            )
        } else {
            MoveFileExW(
                replacement.as_ptr(),
                destination.as_ptr(),
                MOVEFILE_WRITE_THROUGH,
            )
        }
    };
    if success == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn wide(value: &OsStr) -> Vec<u16> {
    value.encode_wide().chain([0]).collect()
}

fn hash(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut digest = Sha256::new();
    io::copy(&mut file, &mut digest)?;
    Ok(hex::encode(digest.finalize()))
}

fn flush(path: &Path, data: &[u8]) -> io::Result<()> {
    let mut file = File::create(path)?;
    file.write_all(data)?;
    file.sync_all()
}

fn wait_for_lock(layout: &Layout) -> io::Result<File> {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        match layout.lock() {
            Err(error) if error.raw_os_error() == Some(32) && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(50));
            }
            other => return other,
        }
    }
}

fn open_parent(pid: u32, legacy_recovery: bool) -> io::Result<Option<OwnedHandle>> {
    let process = unsafe { OpenProcess(SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        let error = io::Error::last_os_error();
        return if legacy_recovery && error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) {
            Ok(None)
        } else {
            Err(error)
        };
    }
    Ok(Some(unsafe { OwnedHandle::from_raw_handle(process) }))
}

fn process_image(process: &OwnedHandle) -> io::Result<PathBuf> {
    let mut path = vec![0u16; 32768];
    let mut size = path.len() as u32;
    if unsafe {
        QueryFullProcessImageNameW(process.as_raw_handle(), 0, path.as_mut_ptr(), &mut size)
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(std::ffi::OsString::from_wide(&path[..size as usize]).into())
}

fn wait_for_exit(process: &OwnedHandle) -> io::Result<()> {
    let result =
        unsafe { WaitForSingleObject(process.as_raw_handle(), TIMEOUT.as_millis() as u32) };
    if result == WAIT_OBJECT_0 {
        Ok(())
    } else {
        Err(io::Error::other("旧版退出超时，更新已取消。"))
    }
}

fn wait_for_probe(child: &mut Child) -> io::Result<ExitStatus> {
    let result = unsafe { WaitForSingleObject(child.as_raw_handle(), TIMEOUT.as_millis() as u32) };
    if result == WAIT_OBJECT_0 {
        child.wait()
    } else {
        child.kill()?;
        child.wait()?;
        Err(io::Error::other("新版启动检查超时。"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_the_running_exe_name_instead_of_the_download_name() {
        let folder = Path::new(r"D:\Program Files\工具");
        for name in [
            PAYLOAD,
            "SwitchEnvVar.exe",
            "SwitchEnv (1).exe",
            "开发环境 & 工具.EXE",
            "runner.exe",
            "SwitchEnv.exe",
        ] {
            let path = folder.join(name);
            let layout = Layout::for_application(&path).unwrap();
            assert_eq!(layout.executable, path);
            assert_eq!(layout.scratch, folder.join(DIRECTORY));
            let runner = Layout::for_runner(&layout.scratch.join(RUNNER), &path).unwrap();
            assert_eq!(runner.executable, path);
            assert_eq!(
                app_command(&layout, &folder.join("data"), true)
                    .unwrap()
                    .get_program(),
                path
            );
        }
    }

    #[test]
    fn runner_rejects_targets_outside_its_installation_and_nested_helpers() {
        let runner = Path::new(r"D:\App\.switchenv-update\runner.exe");
        for target in [
            r"D:\Elsewhere\SwitchEnv.exe",
            r"D:\App\another\tool.exe",
            r"D:\App\.switchenv-update\runner.exe",
            r"D:\App\tool.exe:stream.exe",
            r"D:\App\config.json",
            r"relative.exe",
        ] {
            assert!(
                Layout::for_runner(runner, Path::new(target)).is_err(),
                "{target}"
            );
        }
        assert!(
            Layout::for_runner(
                Path::new(r"D:\App\runner.exe"),
                Path::new(r"D:\App\custom.exe")
            )
            .is_err()
        );
    }

    #[test]
    fn legacy_journals_only_match_the_original_name_and_cannot_redirect_recovery() {
        let mut journal: Journal =
            serde_json::from_str(r#"{"previous_sha256":"one","next_sha256":"two"}"#).unwrap();
        let standard = Layout::for_application(Path::new(r"D:\App\SwitchEnv.exe")).unwrap();
        let custom = Layout::for_application(Path::new(r"D:\App\我的 环境 (1).exe")).unwrap();
        assert!(standard.check_target(&journal).is_ok());
        assert!(custom.check_target(&journal).is_err());
        journal.application = Some(custom.application_name().unwrap().to_owned());
        let encoded = serde_json::to_vec(&journal).unwrap();
        assert!(
            custom
                .check_target(&serde_json::from_slice(&encoded).unwrap())
                .is_ok()
        );
        assert!(standard.check_target(&journal).is_err());
        journal.application = Some(r"..\SwitchEnv.exe".into());
        assert!(standard.check_target(&journal).is_err());
        assert!(custom.check_target(&journal).is_err());
    }

    #[test]
    fn lookup_uses_the_live_process_image_and_rejects_missing_callers() {
        let me = open_parent(std::process::id(), false).unwrap().unwrap();
        let image = process_image(&me).unwrap();
        assert_eq!(
            image.canonicalize().unwrap(),
            std::env::current_exe().unwrap().canonicalize().unwrap()
        );
        assert!(open_parent(0, false).is_err());
    }

    #[test]
    #[ignore = "requires an existing protected SwitchEnv.exe installation"]
    fn verify_installed_update_path_without_mutating_it() {
        let path = PathBuf::from(std::env::var_os("SWITCHENV_TEST_INSTALL_EXE").unwrap());
        let layout = Layout::for_application(&path).unwrap();
        let _guard = layout.trusted(false).unwrap();
        check_data(&path.parent().unwrap().join("data")).unwrap();
        assert!(!layout.scratch.join(JOURNAL).exists());
    }

    #[test]
    fn idle_updater_folder_does_not_block_an_ordinary_portable_launch() {
        let root = std::env::temp_dir().join(format!("switchenv-idle-{}", uuid::Uuid::new_v4()));
        let scratch = root.join(DIRECTORY);
        fs::create_dir_all(&scratch).unwrap();
        let application = root.join(LEGACY_APPLICATION);
        let data = root.join("data");
        assert!(!check_interrupted(&application, &data, false).unwrap());
        let layout = Layout::for_application(&application).unwrap();
        let active = layout.lock().unwrap();
        assert!(check_interrupted(&application, &data, false).unwrap());
        drop(active);
        assert!(!check_interrupted(&application, &data, false).unwrap());
        fs::remove_dir_all(&root).unwrap();
    }
}

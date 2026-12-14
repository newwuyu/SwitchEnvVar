mod bootstrap;
pub(super) mod installation;
mod registry;
mod relaunch;
mod startup;
mod system_batch;
mod terminal;

use std::error::Error;
use std::path::{Path, PathBuf};

use super::session::Session;
use super::updates::install;
use super::{Instance, Workspace, error_dialog, launch, run_demo};
use crate::domain::invalid;
use crate::engine::Store;
use crate::store::FileStore;
pub(super) use bootstrap::authorize_update;
use bootstrap::{current_sid, elevated, request_elevation};
use registry::RegistryEnvironment;
pub(super) use startup::{LoginChange, Startup};
pub(super) use terminal::open_fresh_terminal;

const TITLE: &str = "SwitchEnvVar · Windows 环境变量管理与切换";
const DEMO_TITLE: &str = "SwitchEnvVar · Windows 演示";

pub(crate) fn windows_sid() -> std::io::Result<String> {
    current_sid()
}

pub(super) fn is_elevated() -> bool {
    elevated()
}

#[derive(Default)]
struct Arguments {
    demo: bool,
    hidden: bool,
    wait_instance: bool,
    sid: Option<String>,
    directory: Option<PathBuf>,
    error_log: Option<PathBuf>,
    update_probe: bool,
    update_resume: bool,
    handoff: Option<uuid::Uuid>,
    fixture: bool,
    ordinary_ready: Option<uuid::Uuid>,
}

impl Arguments {
    fn parse() -> Result<Self, Box<dyn Error>> {
        let mut inputs = std::env::args_os().skip(1);
        let mut parsed = Self::default();
        while let Some(flag) = inputs.next() {
            match flag.to_str() {
                Some("--demo") => parsed.demo = true,
                Some("--startup") => parsed.hidden = true,
                Some("--wait-instance") => parsed.wait_instance = true,
                Some("--update-probe") => parsed.update_probe = true,
                Some("--ordinary-ready") => {
                    let id = inputs.next().ok_or_else(|| invalid("缺少启动标识。"))?;
                    parsed.ordinary_ready = Some(uuid::Uuid::parse_str(&id.to_string_lossy())?);
                }
                Some("--update-resume") => parsed.update_resume = true,
                Some("--update-handoff") => {
                    let token = inputs.next().ok_or_else(|| invalid("更新缺少启动标识。"))?;
                    parsed.handoff = Some(uuid::Uuid::parse_str(&token.to_string_lossy())?);
                }
                #[cfg(feature = "update-test")]
                Some("--update-fixture") => parsed.fixture = true,
                Some("--data-dir") => {
                    parsed.directory = Some(
                        inputs
                            .next()
                            .ok_or_else(|| invalid("--data-dir 缺少路径。"))?
                            .into(),
                    )
                }
                Some("--error-log") => {
                    parsed.error_log = Some(
                        inputs
                            .next()
                            .ok_or_else(|| invalid("--error-log 缺少路径。"))?
                            .into(),
                    )
                }
                Some("--expected-user-sid") => {
                    parsed.sid = Some(
                        inputs
                            .next()
                            .and_then(|value| value.into_string().ok())
                            .ok_or_else(|| invalid("--expected-user-sid 缺少有效账号。"))?,
                    );
                }
                _ => {
                    return Err(
                        invalid(format!("无效的启动参数：{}", flag.to_string_lossy())).into(),
                    );
                }
            }
        }
        Ok(parsed)
    }
}

fn path_argument(path: &Path) -> Result<String, Box<dyn Error>> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| invalid("启动路径包含无效 Unicode。").into())
}

fn run(args: &Arguments) -> Result<(), Box<dyn Error>> {
    let executable = std::env::current_exe()?;
    let directory = executable
        .parent()
        .ok_or_else(|| invalid("找不到程序目录。"))?;
    // The candidate's demo mode uses a separate directory even when a production data path was supplied.
    if args.demo {
        return run_demo(DEMO_TITLE, &directory.join("demo-data"), args.hidden);
    }

    let sid = current_sid()?;
    if args
        .sid
        .as_ref()
        .is_some_and(|expected| !expected.eq_ignore_ascii_case(&sid))
    {
        return Err(invalid("提权后的 Windows 账号不匹配。请使用当前账号确认权限。").into());
    }
    let root = match &args.directory {
        Some(path) => std::path::absolute(path)?,
        None => directory.join("data"),
    };
    if args.fixture {
        return run_fixture(args, &executable, &root);
    }
    if !elevated() && (args.handoff.is_some() || args.update_probe || args.update_resume) {
        return Err(invalid("更新启动需要来自同一管理员会话。").into());
    }
    if args.ordinary_ready.is_some() && (elevated() || args.sid.is_none()) {
        return Err(invalid("未能以原账号的普通权限重新启动。").into());
    }
    if args.ordinary_ready.is_none()
        && !args.update_probe
        && args.handoff.is_none()
        && !args.update_resume
        && !args.wait_instance
        && Instance::reopen_existing(&root, &sid, args.hidden)
    {
        return Ok(());
    }
    let adjacent = directory.join("data");
    let preferences =
        crate::store::read_json::<crate::store::Preferences>(&root.join("settings.json"))?
            .unwrap_or_default();
    if preferences.always_admin && !elevated() {
        if args.ordinary_ready.is_some() {
            return Err(invalid("启动设置已更改，请重新运行。").into());
        }
        let mut forwarded = vec![
            "--expected-user-sid".into(),
            sid,
            "--data-dir".into(),
            path_argument(&root)?,
        ];
        if args.hidden {
            forwarded.push("--startup".into());
        }
        if args.wait_instance {
            forwarded.push("--wait-instance".into());
        }
        if let Some(log) = &args.error_log {
            forwarded.extend([
                "--error-log".into(),
                path_argument(&std::path::absolute(log)?)?,
            ]);
        }
        request_elevation(&executable, directory, &forwarded)?;
        return Ok(());
    }

    if args.update_resume {
        install::wait_for_completion(&executable, false)?;
    }
    let marker = args
        .handoff
        .map(|id| install::ready_marker(&executable, id, false))
        .transpose()?;
    if marker.is_none()
        && !args.update_probe
        && args.ordinary_ready.is_none()
        && install::check_interrupted(&executable, &root, false)?
    {
        return Ok(());
    }
    let startup = Startup::new(&executable, &root, sid.clone())?;
    if elevated()
        && !preferences.always_admin
        && !args.update_probe
        && (marker.is_some() || args.hidden || args.sid.is_some())
    {
        // The previous version's updater and HighestAvailable login task both
        // enter here with an elevated token. Keep the desktop unelevated.
        let _store = prepare_store(&root, &sid, root == adjacent)?;
        startup.migrate_and_launch(|| {
            relaunch::ordinary(&executable, &root, &sid, args.hidden, marker)
                .map_err(|error| invalid(error.to_string()))
        })?;
        return Ok(());
    }
    let instance = Instance::live(&root, &sid, args.wait_instance)?;
    if !instance.is_primary() {
        if args.update_probe || marker.is_some() {
            return Err(invalid("新版启动检查遇到另一个运行实例。").into());
        }
        if !args.hidden {
            instance.request_show()?;
        }
        return Ok(());
    }
    let store = if args.update_probe {
        FileStore::open(&root)?
    } else {
        match prepare_store(&root, &sid, root == adjacent) {
            Err(crate::domain::Error::Io(e))
                if e.kind() == std::io::ErrorKind::PermissionDenied
                    && !elevated()
                    && root == adjacent
                    && args.ordinary_ready.is_none() =>
            {
                // One-time provision for a protected v0.4 installation or a
                // fresh install under Program Files. Never grant rights above data.
                let _guard = install::pin_data_setup(&executable)?;
                bootstrap::run_action(
                    &executable,
                    &["--prepare-user-data".into(), sid.clone()],
                    "配置目录尚未准备好，请使用本账号确认一次管理员权限。",
                )?;
                prepare_store(&root, &sid, true)?
            }
            result => result?,
        }
    };
    if (args.update_probe || marker.is_some())
        && (!root.join("state.json").is_file() || store.load_pending()?.is_some())
    {
        return Err(invalid("新版启动检查未找到可读取的已提交配置。").into());
    }
    check_owner(&store.load()?, &sid)?;
    let mut workspace = Workspace::new(Session::open(store, Box::new(RegistryEnvironment), false)?);
    if args.update_probe {
        return super::verify_update_startup(TITLE, instance, workspace);
    }
    let migration = startup.migrate_legacy();
    workspace.enable_startup_controls(startup, migration);
    workspace.always_admin = preferences.always_admin;
    if let Some(id) = args.ordinary_ready {
        workspace.ordinary_ready = Some(relaunch::signal(id)?);
    }
    workspace.enable_updates(root);
    workspace.ready_marker = marker;
    launch(TITLE, args.hidden, instance, workspace)?;
    Ok(())
}

fn check_owner(state: &crate::domain::State, sid: &str) -> crate::domain::Result<()> {
    if state
        .user_sid
        .as_ref()
        .is_some_and(|owner| !owner.eq_ignore_ascii_case(sid))
    {
        return Err(invalid("此数据目录属于另一 Windows 账号。"));
    }
    Ok(())
}

fn prepare_store(root: &Path, sid: &str, adjacent: bool) -> crate::domain::Result<FileStore> {
    let mut store = FileStore::open(root)?;
    let mut state = store.load()?;
    check_owner(&state, sid)?;
    if adjacent {
        store.prepare_adjacent_data(sid)?;
    }
    store.protect_user_files(sid, &state)?;
    if !root.join("state.json").try_exists()? {
        let _guard = store.lock_writes()?;
        if root.join("state.json").try_exists()? || store.load_pending()?.is_some() {
            return Err(invalid(
                "数据目录刚刚发生变化或有未完成的事务，请检查后重新启动。",
            ));
        }
        state.user_sid = Some(sid.to_owned());
        state.create_profile("我的开发环境", "")?;
        store.save(&state)?;
    }
    Ok(store)
}

pub(super) fn request_recovery(executable: &Path, data: &Path) -> crate::domain::Result<()> {
    bootstrap::run_action(
        executable,
        &[
            "--recover-install".into(),
            current_sid()?,
            data.to_str()
                .ok_or_else(|| invalid("数据目录格式不受支持。"))?
                .to_owned(),
        ],
        "请确认管理员权限以恢复上次更新。",
    )
}

fn privileged_action() -> Option<crate::domain::Result<()>> {
    let mut arguments = std::env::args_os().skip(1);
    let action = arguments.next()?.into_string().ok()?;
    if !matches!(
        action.as_str(),
        "--prepare-user-data" | "--manage-login" | "--apply-system-batch" | "--recover-install"
    ) {
        return None;
    }
    Some((|| {
        let mut args = arguments.map(|arg| arg.into_string().unwrap_or_default());
        let sid = current_sid()?;
        let executable = std::env::current_exe()?;
        let bad = || invalid("请以当前 Windows 账号确认请求。");
        if !elevated() || args.next().as_ref() != Some(&sid) {
            return Err(bad());
        }
        let rest = args.collect::<Vec<_>>();
        match (action.as_str(), rest.as_slice()) {
            ("--prepare-user-data", []) => {
                let _guard = install::pin_data_setup(&executable)?;
                let root = executable.parent().ok_or_else(bad)?.join("data");
                prepare_store(&root, &sid, true)?;
                Startup::new(&executable, &root, sid)?.migrate_legacy()
            }
            ("--manage-login", [data, value, revision]) if Path::new(data).is_absolute() => {
                Startup::new(&executable, Path::new(data), sid)?
                    .apply_verified(value.parse::<bool>().map_err(|_| bad())?, revision)
            }
            ("--apply-system-batch", [pid, id, digest]) => system_batch::serve(
                pid.parse().map_err(|_| bad())?,
                uuid::Uuid::parse_str(id).map_err(|_| bad())?,
                digest,
            ),
            ("--recover-install", [data]) if Path::new(data).is_absolute() => {
                install::check_interrupted(&executable, Path::new(data), false)?;
                Ok(())
            }
            _ => Err(bad()),
        }
    })())
}

fn run_fixture(args: &Arguments, executable: &Path, root: &Path) -> Result<(), Box<dyn Error>> {
    if !cfg!(feature = "update-test") || elevated() || args.directory.is_none() {
        return Err(invalid("更新验收需要普通权限和独立数据目录。").into());
    }
    if args.update_resume {
        install::wait_for_completion(executable, true)?;
    }
    let marker = args
        .handoff
        .map(|id| install::ready_marker(executable, id, true))
        .transpose()?;
    if marker.is_none() && !args.update_probe && install::check_interrupted(executable, root, true)?
    {
        return Ok(());
    }
    let instance = Instance::demo(root)?;
    if !instance.is_primary() {
        return Err(invalid("更新验收实例已在运行。").into());
    }
    if args.update_probe && root.join("reject-update-probe").try_exists()? {
        return Err(invalid("更新验收注入的启动失败。").into());
    }
    let mut workspace = Workspace::new(super::demo::open(root)?);
    if args.update_probe {
        return super::verify_update_startup(DEMO_TITLE, instance, workspace);
    }
    if marker.is_some() && root.join("reject-update-handoff").try_exists()? {
        return Err(invalid("更新验收注入的正式启动失败。").into());
    }
    workspace.ready_marker = marker;
    launch(DEMO_TITLE, args.hidden, instance, workspace)?;
    Ok(())
}

// Setup has already obtained consent. Only a registered, protected copy may
// prepare the adjacent data directory. No caller-controlled paths or accounts.
fn installation_action() -> Option<crate::domain::Result<()>> {
    let mut args = std::env::args_os().skip(1);
    let provision = match args.next()?.to_str()? {
        "--verify-installation" => false,
        "--provision-installation" => true,
        _ => return None,
    };
    Some((|| {
        let interactive = match args.next() {
            None => false,
            Some(flag) if provision && flag == "--interactive" => true,
            _ => return Err(invalid("安装参数无效。")),
        };
        if args.next().is_some() || (provision && !elevated()) {
            return Err(invalid("安装登记检查失败。"));
        }
        let exe = std::env::current_exe()?;
        let _guard = install::pin_installation(&exe)?;
        if provision {
            let root = exe
                .parent()
                .ok_or_else(|| invalid("找不到安装目录。"))?
                .join("data");
            let sid = current_sid()?;
            let mut store = FileStore::open(&root)?;
            let state = store.load()?;
            check_owner(&state, &sid)?;
            store.prepare_adjacent_data(&sid)?;
            store.protect_user_files(&sid, &state)?;
            Startup::new(&exe, &root, sid)?.reconcile_installation(interactive)?;
        }
        Ok(())
    })())
}

pub fn run_candidate() -> std::process::ExitCode {
    if let Some(result) = installation_action().or_else(privileged_action) {
        return match result {
            Ok(()) => std::process::ExitCode::SUCCESS,
            Err(_) => std::process::ExitCode::FAILURE,
        };
    }
    if let Some(result) = install::dispatch() {
        return if result.is_ok() {
            std::process::ExitCode::SUCCESS
        } else {
            std::process::ExitCode::FAILURE
        };
    }
    let parsed = match Arguments::parse() {
        Ok(parsed) => parsed,
        Err(error) => {
            error_dialog(TITLE, &error.to_string());
            return std::process::ExitCode::from(2);
        }
    };
    match run(&parsed) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            if let Some(log) = parsed.error_log {
                let _ = std::fs::write(log, error.to_string());
            } else if !parsed.update_probe && parsed.handoff.is_none() {
                error_dialog(TITLE, &error.to_string());
            }
            std::process::ExitCode::from(2)
        }
    }
}

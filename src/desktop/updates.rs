mod github;
pub(super) mod install;
mod package;

use std::io;
use std::path::Path;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::thread;
use std::time::{Duration, Instant};

use cpui::{Ui, Waker};
use semver::Version;
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
    IDispatch, IServiceProvider,
};
use windows::Win32::System::Variant::{VARIANT, VT_BSTR, VariantClear};
use windows::Win32::UI::Shell::{
    CSIDL_DESKTOP, IShellBrowser, IShellDispatch2, IShellFolderViewDual, IShellWindows,
    SID_STopLevelBrowser, SVGIO_BACKGROUND, SWC_DESKTOP, SWFO_NEEDDISPATCH, ShellWindows,
};
use windows::core::{BSTR, Interface};

use super::{VERSION, native::installation::Edition};
const RELEASES: &str = "https://github.com/newwuyu/SwitchEnvVar/releases";
const PORTABLE: &str = "SwitchEnvVar-Portable-x64.zip";
const SETUP: &str = "SwitchEnvVar-Setup-x64.exe";
const CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
const RETRY_INTERVAL: Duration = Duration::from_secs(60 * 60);
const MANUAL_COOLDOWN: Duration = Duration::from_secs(30);

#[derive(Clone)]
enum Status {
    Current,
    Available(Version),
    Signed(Version),
    NoCompatiblePackage,
    Unavailable,
    RateLimited(Duration),
}

pub(super) struct UpdateCheck {
    edition: Edition,
    request: SyncSender<()>,
    results: Receiver<Status>,
    checked: Option<Status>,
    checking: bool,
    browser_error: bool,
    install_blocked: Option<String>,
    waker: Waker,
    download: Option<Receiver<io::Result<(Version, package::Package)>>>,
    result: Option<String>,
}

impl UpdateCheck {
    pub(super) fn start(waker: Waker) -> Self {
        let delay = Duration::from_secs(15 + u64::from(std::process::id() % 30));
        Self::start_worker(waker, delay, github::check, Edition::current())
    }

    fn start_worker(
        waker: Waker,
        delay: Duration,
        check: impl Fn() -> io::Result<Status> + Send + 'static,
        edition: Edition,
    ) -> Self {
        let (request, requests) = mpsc::sync_channel(1);
        let (completed, results) = mpsc::channel();
        let notify = waker.clone();
        let _ = thread::Builder::new()
            .name("github-update-check".into())
            .spawn(move || {
                let mut next_automatic = Instant::now() + delay;
                let mut next_request = Instant::now();
                let mut cached = Status::Unavailable;
                while let Ok(()) | Err(RecvTimeoutError::Timeout) =
                    requests.recv_timeout(next_automatic.saturating_duration_since(Instant::now()))
                {
                    if Instant::now() >= next_request {
                        cached = check().unwrap_or(Status::Unavailable);
                        let now = Instant::now();
                        let interval = match cached {
                            Status::RateLimited(delay) => delay,
                            Status::Unavailable => RETRY_INTERVAL,
                            _ => CHECK_INTERVAL,
                        };
                        next_automatic = now + interval;
                        next_request = now
                            + if matches!(cached, Status::RateLimited(_)) {
                                interval
                            } else {
                                MANUAL_COOLDOWN
                            };
                        // Keep the REST retry deadline even if the signed release
                        // files are available through GitHub's public download URL.
                        if matches!(cached, Status::RateLimited(_))
                            && let Ok(status) = github::latest_signed_release()
                        {
                            cached = status;
                        }
                    }
                    if completed.send(cached.clone()).is_err() {
                        break;
                    }
                    notify.wake();
                }
            });
        Self {
            edition,
            request,
            results,
            checked: None,
            checking: false,
            browser_error: false,
            install_blocked: None,
            waker,
            download: None,
            result: if edition == Edition::Installed {
                std::env::current_exe()
                    .ok()
                    .and_then(|path| install::startup_report(&path))
            } else {
                None
            },
        }
    }

    pub(super) fn receive(&mut self, data: Option<&Path>) {
        if self.download.is_some() {
            return;
        }
        if let Some(result) = self.results.try_iter().last() {
            self.install_blocked = match (&result, data) {
                (Status::Signed(_), Some(data)) if self.edition == Edition::Installed => {
                    install::preflight(data).err().map(|e| e.to_string())
                }
                _ => None,
            };
            self.checked = Some(result);
            self.checking = false;
            self.browser_error = false;
        }
    }

    pub(super) fn available(&self) -> bool {
        matches!(self.checked, Some(Status::Available(_) | Status::Signed(_)))
    }

    pub(super) fn install_ready(&mut self, data: &Path) -> bool {
        let Some(download) = &self.download else {
            return false;
        };
        let ready = match download.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(mpsc::TryRecvError::Disconnected) => Err(io::Error::other("下载线程已退出。")),
        };
        self.download = None;
        let result = ready
            .map_err(crate::domain::Error::from)
            .and_then(|(version, package)| install::stage(&version, &package, data, false));
        match result {
            Ok(()) => true,
            Err(error) => {
                self.result = Some(format!("无法安装更新。{error}"));
                false
            }
        }
    }

    fn start_download(&mut self, version: Version) {
        if self.edition != Edition::Installed {
            return;
        }
        let (send, receive) = mpsc::channel();
        let waker = self.waker.clone();
        self.result = None;
        let started = thread::Builder::new()
            .name("github-update-download".into())
            .spawn(move || {
                let result = package::Package::download(&version).map(|package| (version, package));
                let _ = send.send(result);
                waker.wake();
            });
        match started {
            Ok(_) => self.download = Some(receive),
            Err(error) => self.result = Some(format!("无法开始下载。{error}")),
        }
    }

    pub(super) fn ui(&mut self, ui: &mut Ui<'_>, data: Option<&Path>) {
        let installed = self.edition == Edition::Installed;
        ui.text(format!("当前版本 v{VERSION} · {}", self.edition.label()));
        ui.row().gap(8).items_center().children(|ui| {
            let label = if self.checking {
                "正在检查…"
            } else {
                "检查更新"
            };
            if ui
                .button(label)
                .disabled(self.checking || self.download.is_some())
                .clicked()
            {
                match self.request.try_send(()) {
                    Ok(()) | Err(TrySendError::Full(())) => self.checking = true,
                    Err(TrySendError::Disconnected(())) => self.checked = Some(Status::Unavailable),
                }
            }
            if !installed {
                if self.available() && ui.button("前往下载").outline().clicked() {
                    self.browser_error = open_asset(PORTABLE).is_err();
                }
                if ui.button("下载安装版").outline().clicked() {
                    self.browser_error = open_asset(SETUP).is_err();
                }
            } else if let Some(Status::Available(version) | Status::Signed(version)) = &self.checked
                && ui.button("打开 GitHub 发布页").clicked()
            {
                self.browser_error = open_release(version).is_err();
            }
        });
        match &self.checked {
            Some(Status::Current) => {
                ui.text("没有更高的正式版本。");
            }
            Some(Status::Available(version) | Status::Signed(version)) => {
                ui.text(format!("发现新版本 v{version}。"));
            }
            Some(Status::NoCompatiblePackage) => {
                ui.text("最新正式版暂未提供 Windows x64 便携包。");
            }
            Some(Status::Unavailable) => {
                ui.text("暂时无法检查更新，请稍后重试。");
            }
            Some(Status::RateLimited(_)) => {
                ui.text("GitHub 限制了请求频率，稍后会自动重试。");
            }
            None => {}
        }
        if !installed {
            ui.text("便携版请手动更新。安装版支持在应用内下载、验签和回退。")
                .text_sm()
                .muted();
        } else if let Some(Status::Signed(version)) = &self.checked {
            if let Some(reason) = &self.install_blocked {
                ui.text(format!("本机暂时无法自动安装。{reason}"));
            } else if self.download.is_some() {
                ui.text("正在下载并验证更新…");
                if ui.button("取消更新").outline().clicked() {
                    self.download = None;
                    self.result = Some("已取消更新。".into());
                }
            } else {
                ui.text(if super::native::is_elevated() {
                    "安装更新后将重启 SwitchEnvVar。"
                } else {
                    "下载验证后将请求管理员确认。取消后可继续使用当前版本。"
                });
                if ui.button("下载并安装").clicked() {
                    match data.map(install::preflight).transpose() {
                        Ok(_) => self.start_download(version.clone()),
                        Err(error) => self.install_blocked = Some(error.to_string()),
                    }
                }
            }
        }
        if let Some(message) = &self.result {
            ui.text(message);
        }
        if self.browser_error {
            ui.text(format!("无法打开浏览器，请访问 {RELEASES}/latest"));
        }
    }
}

fn open_asset(file: &str) -> windows::core::Result<()> {
    shell_open(&format!("{RELEASES}/latest/download/{file}"), "")
}

fn open_release(version: &Version) -> windows::core::Result<()> {
    shell_open(&format!("{RELEASES}/tag/v{version}"), "")
}

/// Route through the interactive desktop, so an elevated updater doesn't
/// accidentally leave the new UI running with its own administrator token.
pub(super) fn shell_open(target: &str, arguments: &str) -> windows::core::Result<()> {
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok()?;
    let result = (|| unsafe {
        // Ask the desktop shell to open the link with the interactive user's permissions.
        let windows: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_ALL)?;
        let empty = VARIANT::default();
        let location = VARIANT::from(CSIDL_DESKTOP as i32);
        let mut hwnd = 0;
        let desktop =
            windows.FindWindowSW(&location, &empty, SWC_DESKTOP, &mut hwnd, SWFO_NEEDDISPATCH)?;
        let services: IServiceProvider = desktop.cast()?;
        let browser: IShellBrowser = services.QueryService(&SID_STopLevelBrowser)?;
        let folder_dispatch: IDispatch = browser
            .QueryActiveShellView()?
            .GetItemObject(SVGIO_BACKGROUND)?;
        let folder: IShellFolderViewDual = folder_dispatch.cast()?;
        let shell: IShellDispatch2 = folder.Application()?.cast()?;
        let mut parameters = VARIANT::default();
        if !arguments.is_empty() {
            let value = &mut *parameters.Anonymous.Anonymous;
            value.vt = VT_BSTR;
            value.Anonymous.bstrVal = std::mem::ManuallyDrop::new(BSTR::from(arguments));
        }
        let opened = shell.ShellExecute(&BSTR::from(target), &parameters, &empty, &empty, &empty);
        let _ = VariantClear(&mut parameters);
        opened
    })();
    unsafe { CoUninitialize() };
    result
}

#[cfg(test)]
pub(super) fn mock_available_check(waker: Waker, edition: Edition) -> UpdateCheck {
    UpdateCheck::start_worker(
        waker,
        CHECK_INTERVAL,
        || Ok(Status::Signed(Version::new(1, 2, 3))),
        edition,
    )
}

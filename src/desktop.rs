mod demo;
#[cfg(feature = "windows-integration")]
mod native;
mod session;
mod shell;
#[cfg(feature = "windows-integration")]
mod updates;
mod variables;
mod workspace;

use std::error::Error;
use std::ptr::null_mut;
use std::sync::mpsc::{Receiver, channel};

use cpui::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use cpui::{App, AppControl, Locale, Options, Ui, Waker, Window};
use shell::{Command, Inbox, Instance, Listener, Tray};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    IsIconic, IsWindowVisible, MB_ICONERROR, MessageBoxW,
};
use workspace::Workspace;

const PREVIEW_TITLE: &str = "SwitchEnvVar · CPUI 预览";
#[cfg(not(feature = "update-test"))]
const VERSION: &str = env!("CARGO_PKG_VERSION");
#[cfg(feature = "update-test")]
const VERSION: &str = match option_env!("SWITCHENV_UPDATE_TEST_VERSION") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};

struct Desktop {
    listener: Option<Listener>,
    tray: Option<Tray>,
    instance: Instance,
    title: &'static str,
    commands: Option<Receiver<Command>>,
    waker: Option<Waker>,
    acknowledge_show: bool,
    hide_on_close: bool,
    quit_when_idle: bool,
    startup_error: Option<String>,
    workspace: Workspace,
    #[cfg(feature = "windows-integration")]
    update_probe: Option<std::rc::Rc<std::cell::Cell<bool>>>,
}

impl Desktop {
    fn new(instance: Instance, workspace: Workspace, title: &'static str) -> Self {
        Self {
            instance,
            title,
            listener: None,
            tray: None,
            commands: None,
            waker: None,
            acknowledge_show: false,
            hide_on_close: false,
            quit_when_idle: false,
            startup_error: None,
            workspace,
            #[cfg(feature = "windows-integration")]
            update_probe: None,
        }
    }

    fn show(tray: Option<&Tray>, app: &mut AppControl<'_>) {
        if let Some(tray) = tray {
            tray.restore_minimized();
        }
        app.focus_window(Window::MAIN);
    }
}

impl App for Desktop {
    fn close_requested(&mut self, _: Window) -> bool {
        self.hide_on_close = true;
        if let Some(waker) = &self.waker {
            waker.wake();
        }
        false
    }

    fn update(&mut self, app: &mut AppControl<'_>) {
        let commands = self.commands.get_or_insert_with(|| {
            let (send, receive) = channel();
            let waker = app.waker();
            self.waker = Some(waker.clone());
            let inbox = Inbox::new(send, waker);
            match (
                self.instance.listen(inbox.clone()),
                Tray::new(inbox, self.title),
            ) {
                (Ok(listener), Ok(tray)) => {
                    tray.set_groups(self.workspace.tray_groups());
                    self.listener = Some(listener);
                    self.tray = Some(tray);
                    #[cfg(feature = "windows-integration")]
                    self.workspace.start_update_checks(app.waker());
                }
                (Err(error), _) | (_, Err(error)) => {
                    self.startup_error = Some(error.to_string());
                }
            }
            receive
        });
        if self.startup_error.is_some() {
            #[cfg(feature = "windows-integration")]
            if self.update_probe.is_some() {
                app.quit();
                return;
            }
            error_dialog(
                self.title,
                self.startup_error.as_deref().unwrap_or_default(),
            );
            app.quit();
            return;
        }
        #[cfg(feature = "windows-integration")]
        if let Some(ready) = &self.update_probe {
            ready.set(self.tray.as_ref().is_some_and(Tray::has_icon));
            app.quit();
            return;
        }
        #[cfg(feature = "windows-integration")]
        if let Some(marker) = self.workspace.ready_marker.take()
            && (!self.tray.as_ref().is_some_and(Tray::has_icon)
                || std::fs::write(marker, std::process::id().to_string()).is_err())
        {
            app.quit();
            return;
        }

        #[cfg(feature = "windows-integration")]
        if let Some(event) = &self.workspace.ordinary_ready {
            use std::os::windows::io::AsRawHandle;
            if !self.tray.as_ref().is_some_and(Tray::has_icon)
                || unsafe { windows_sys::Win32::System::Threading::SetEvent(event.as_raw_handle()) }
                    == 0
            {
                app.quit();
                return;
            }
        }

        if std::mem::take(&mut self.hide_on_close) {
            app.hide_window(Window::MAIN);
        }
        self.workspace.poll_commit();
        if self.quit_when_idle && !self.workspace.busy() {
            app.quit();
            return;
        }
        #[cfg(feature = "windows-integration")]
        if self.workspace.receive_update_result() {
            app.quit();
            return;
        }
        for command in commands.try_iter() {
            match command {
                Command::Reopen => {
                    self.acknowledge_show = true;
                    Self::show(self.tray.as_ref(), app);
                    if let Some(tray) = &self.tray {
                        tray.ensure_icon();
                    }
                }
                Command::Open => Self::show(self.tray.as_ref(), app),
                Command::ToggleGroup(id) => {
                    Self::show(self.tray.as_ref(), app);
                    self.workspace.request_tray_change(Some(id));
                }
                Command::DisableAllGroups => {
                    Self::show(self.tray.as_ref(), app);
                    self.workspace.request_tray_change(None);
                }
                Command::HideMinimized => {
                    if app.is_window_minimized(Window::MAIN) {
                        app.hide_window(Window::MAIN);
                    }
                }
                Command::Quit => {
                    if self.workspace.busy() {
                        self.quit_when_idle = true;
                        return;
                    }
                    app.quit();
                    return;
                }
            }
        }
    }

    fn ui(&mut self, ui: &mut Ui<'_>) {
        if let Ok(handle) = ui.window_handle()
            && let RawWindowHandle::Win32(handle) = handle.as_raw()
        {
            let hwnd = handle.hwnd.get() as _;
            if let Some(tray) = &mut self.tray {
                tray.observe_main(hwnd);
            }
            if self.acknowledge_show && unsafe { IsWindowVisible(hwnd) != 0 && IsIconic(hwnd) == 0 }
            {
                self.acknowledge_show = false;
                self.instance.acknowledge();
            }
        }

        let tray_available = self.tray.as_ref().is_some_and(Tray::has_icon);
        self.workspace.ui(ui, tray_available);
        if let Some(tray) = &self.tray {
            tray.set_groups(self.workspace.tray_groups());
        }
    }
}

fn error_dialog(title: &str, message: &str) {
    unsafe {
        MessageBoxW(
            null_mut(),
            shell::wide(message).as_ptr(),
            shell::wide(title).as_ptr(),
            MB_ICONERROR,
        );
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let start_hidden = std::env::args_os().any(|arg| arg == "--startup");
    let executable = std::env::current_exe()?;
    let root = executable
        .parent()
        .expect("absolute executable path")
        .join("demo-data");
    run_demo(PREVIEW_TITLE, &root, start_hidden)
}

fn run_demo(
    title: &'static str,
    root: &std::path::Path,
    start_hidden: bool,
) -> Result<(), Box<dyn Error>> {
    let instance = Instance::demo(root)?;
    if !instance.is_primary() {
        if !start_hidden {
            instance.request_show()?;
        }
        return Ok(());
    }

    let workspace = Workspace::new(demo::open(root)?);
    launch(title, start_hidden, instance, workspace)?;
    Ok(())
}

fn launch(
    title: &'static str,
    start_hidden: bool,
    instance: Instance,
    workspace: Workspace,
) -> Result<(), cpui::Error> {
    let options = Options::new(title)
        .size(1080, 630)
        .min_size(880, 480)
        .centered()
        .visible(!start_hidden)
        .locale(Locale::zh_cn());
    cpui::run(options, Desktop::new(instance, workspace, title))
}

#[cfg(feature = "windows-integration")]
fn verify_update_startup(
    title: &'static str,
    instance: Instance,
    workspace: Workspace,
) -> Result<(), Box<dyn Error>> {
    let ready = std::rc::Rc::new(std::cell::Cell::new(false));
    let mut desktop = Desktop::new(instance, workspace, title);
    desktop.update_probe = Some(ready.clone());
    cpui::run(
        Options::new(title).visible(false).locale(Locale::zh_cn()),
        desktop,
    )?;
    if !ready.get() {
        return Err(std::io::Error::other("新版未能注册托盘图标。").into());
    }
    Ok(())
}

pub fn run_preview() -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            error_dialog(PREVIEW_TITLE, &error.to_string());
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(feature = "windows-integration")]
pub use native::run_candidate;

#[cfg(all(test, feature = "windows-integration"))]
pub(crate) use native::windows_sid;

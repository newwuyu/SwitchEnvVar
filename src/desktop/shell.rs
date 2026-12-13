use std::cell::{Cell, RefCell};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use cpui::Waker;
#[cfg(feature = "windows-integration")]
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Foundation::{
    CloseHandle, HANDLE, HWND, LPARAM, LRESULT, POINT, RECT, WAIT_ABANDONED, WAIT_OBJECT_0,
    WAIT_TIMEOUT, WPARAM,
};
#[cfg(feature = "windows-integration")]
use windows_sys::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::SYNCHRONIZE;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::{
    CreateEventW, CreateMutexW, EVENT_MODIFY_STATE, GetCurrentThreadId, INFINITE, OpenEventW,
    ReleaseMutex, ResetEvent, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
};
use windows_sys::Win32::UI::Shell::{
    DefSubclassProc, NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NIM_SETFOCUS, NIM_SETVERSION, NIN_SELECT, NINF_KEY, NOTIFYICON_VERSION_4, NOTIFYICONDATAW,
    RemoveWindowSubclass, SetWindowSubclass, Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::MF_CHECKED;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CREATESTRUCTW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
    DestroyWindow, EnumThreadWindows, FindWindowExW, GA_ROOT, GWLP_USERDATA, GetAncestor,
    GetClassNameW, GetCursorPos, GetForegroundWindow, GetWindowLongPtrW, GetWindowRect,
    GetWindowThreadProcessId, HICON, HWND_TOPMOST, ICON_BIG, ICON_SMALL, IsIconic, IsWindowVisible,
    LoadIconW, MF_SEPARATOR, MF_STRING, PostMessageW, RegisterClassW, RegisterWindowMessageW,
    SIZE_MINIMIZED, SW_RESTORE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE,
    SendMessageW, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    TPM_NOANIMATION, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, WM_APP,
    WM_CONTEXTMENU, WM_LBUTTONDBLCLK, WM_NCCREATE, WM_NCDESTROY, WM_NULL, WM_RBUTTONUP, WM_SETICON,
    WM_SIZE, WNDCLASSW, WS_EX_TOOLWINDOW, WindowFromPoint,
};
#[cfg(feature = "windows-integration")]
use windows_sys::Win32::UI::WindowsAndMessaging::{ChangeWindowMessageFilterEx, MSGFLT_ALLOW};

const TRAY_MESSAGE: u32 = WM_APP + 1;
const TRAY_ICON_ID: u32 = 1;
const APP_ICON_RESOURCE: usize = 1;
const NIN_KEYSELECT: u32 = NIN_SELECT | NINF_KEY;
const OPEN_ITEM: usize = 1;
const QUIT_ITEM: usize = 2;
const DISABLE_ALL_ITEM: usize = 3;
const GROUP_ITEM_START: usize = 4;
const MAIN_SUBCLASS: usize = 1;
const SHOW_TIMEOUT_MS: u32 = 4_000;

pub fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain([0]).collect()
}

pub enum Command {
    Reopen,
    Open,
    HideMinimized,
    Quit,
    ToggleGroup(String),
    DisableAllGroups,
}

#[derive(Clone)]
pub(super) struct TrayGroup {
    pub id: String,
    pub name: String,
    pub enabled: bool,
}

#[derive(Clone)]
pub struct Inbox {
    send: mpsc::Sender<Command>,
    waker: Waker,
}

impl Inbox {
    pub fn new(send: mpsc::Sender<Command>, waker: Waker) -> Self {
        Self { send, waker }
    }

    fn send(&self, command: Command) {
        if self.send.send(command).is_ok() {
            self.waker.wake();
        }
    }
}

struct Handle(HANDLE);

// These kernel handles support signaling and waiting from multiple threads. Arc keeps
// the underlying handle open until the listener has stopped using it.
unsafe impl Send for Handle {}
unsafe impl Sync for Handle {}

impl Handle {
    fn new(handle: HANDLE) -> io::Result<Self> {
        if handle.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(handle))
        }
    }

    fn event(name: Option<&[u16]>) -> io::Result<Self> {
        Self::new(unsafe { CreateEventW(null(), 0, 0, name.map_or(null(), <[u16]>::as_ptr)) })
    }

    fn signal(&self) -> io::Result<()> {
        if unsafe { SetEvent(self.0) } == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

pub struct Instance {
    singleton: Handle,
    primary: bool,
    request: Option<Arc<Handle>>,
    shown: Option<Handle>,
    key: String,
    request_name: Vec<u16>,
    shown_name: Vec<u16>,
}

impl Instance {
    pub fn demo(root: &std::path::Path) -> io::Result<Self> {
        let mut hasher = DefaultHasher::new();
        crate::domain::invariant_uppercase(&root.to_string_lossy()).hash(&mut hasher);
        let key = format!(r"Local\SwitchEnvVar-preview-{:016X}", hasher.finish());
        Self::acquire(key, 0, null())
    }

    #[cfg(feature = "windows-integration")]
    fn live_key(root: &std::path::Path, sid: &str) -> String {
        use sha2::{Digest, Sha256};
        let mut identity = crate::domain::invariant_uppercase(&root.to_string_lossy());
        identity.push_str(sid);
        let digest = Sha256::digest(identity.as_bytes());
        let suffix = digest[..12]
            .iter()
            .map(|byte| format!("{byte:02X}"))
            .collect::<String>();
        format!(r"Local\SwitchEnv-{suffix}")
    }

    #[cfg(feature = "windows-integration")]
    pub fn reopen_existing(root: &std::path::Path, sid: &str, hidden: bool) -> bool {
        let key = Self::live_key(root, sid);
        let request = wide(&format!("{key}-open"));
        let shown = wide(&format!("{key}-shown"));
        let Ok(_request) =
            Handle::new(unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, request.as_ptr()) })
        else {
            return false;
        };
        hidden || Self::signal_show(&key, &request, &shown).is_ok()
    }

    #[cfg(feature = "windows-integration")]
    pub fn live(root: &std::path::Path, sid: &str, wait: bool) -> io::Result<Self> {
        let key = Self::live_key(root, sid);
        let mut descriptor = null_mut();
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                // Permit this account's medium-integrity launcher to signal an
                // elevated tray without elevating a second copy.
                wide(&format!("D:P(A;;GA;;;{sid})S:(ML;;NW;;;ME)")).as_ptr(),
                1,
                &mut descriptor,
                null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        let result = Self::acquire(key, if wait { 10_000 } else { 0 }, &attributes);
        unsafe { LocalFree(descriptor) };
        result
    }

    fn acquire(
        key: String,
        timeout: u32,
        event_security: *const SECURITY_ATTRIBUTES,
    ) -> io::Result<Self> {
        let singleton = Handle::new(unsafe { CreateMutexW(null(), 0, wide(&key).as_ptr()) })?;
        let primary = match unsafe { WaitForSingleObject(singleton.0, timeout) } {
            WAIT_OBJECT_0 | WAIT_ABANDONED => true,
            WAIT_TIMEOUT => false,
            _ => return Err(io::Error::last_os_error()),
        };
        let request_name = wide(&format!("{key}-open"));
        let shown_name = wide(&format!("{key}-shown"));
        let mut instance = Self {
            singleton,
            primary,
            request: None,
            shown: None,
            key,
            request_name,
            shown_name,
        };
        if primary {
            instance.request = Some(Arc::new(Handle::new(unsafe {
                CreateEventW(event_security, 0, 0, instance.request_name.as_ptr())
            })?));
            // The C# 0.2.3 launcher opens a manual-reset shown event.
            instance.shown = Some(Handle::new(unsafe {
                CreateEventW(event_security, 1, 0, instance.shown_name.as_ptr())
            })?);
        }
        Ok(instance)
    }

    pub fn is_primary(&self) -> bool {
        self.primary
    }

    pub fn listen(&self, inbox: Inbox) -> io::Result<Listener> {
        let done = Arc::new(Handle::event(None)?);
        let stop = Arc::clone(&done);
        let request = Arc::clone(
            self.request
                .as_ref()
                .expect("primary instance owns the request event"),
        );
        let thread = thread::Builder::new()
            .name("preview-reopen".into())
            .spawn(move || {
                let events = [stop.0, request.0];
                while unsafe { WaitForMultipleObjects(2, events.as_ptr(), 0, INFINITE) }
                    == WAIT_OBJECT_0 + 1
                {
                    inbox.send(Command::Reopen);
                }
            })?;
        Ok(Listener {
            done,
            thread: Some(thread),
        })
    }

    pub fn request_show(&self) -> io::Result<()> {
        Self::signal_show(&self.key, &self.request_name, &self.shown_name)
    }

    fn signal_show(key: &str, request_name: &[u16], shown_name: &[u16]) -> io::Result<()> {
        // A single secondary waits on the acknowledgement at a time.
        let opener = Handle::new(unsafe {
            CreateMutexW(null(), 0, wide(&format!("{key}-opener")).as_ptr())
        })?;
        match unsafe { WaitForSingleObject(opener.0, SHOW_TIMEOUT_MS) } {
            WAIT_OBJECT_0 | WAIT_ABANDONED => {}
            WAIT_TIMEOUT => return Err(show_timeout()),
            _ => return Err(io::Error::last_os_error()),
        }
        let started = std::time::Instant::now();
        let result = loop {
            let request =
                Handle::new(unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, request_name.as_ptr()) });
            let shown = Handle::new(unsafe {
                OpenEventW(EVENT_MODIFY_STATE | SYNCHRONIZE, 0, shown_name.as_ptr())
            });
            let remaining = SHOW_TIMEOUT_MS.saturating_sub(started.elapsed().as_millis() as u32);
            if let (Ok(request), Ok(shown)) = (request, shown) {
                break (|| {
                    if unsafe { ResetEvent(shown.0) } == 0 {
                        return Err(io::Error::last_os_error());
                    }
                    request.signal()?;
                    match unsafe { WaitForSingleObject(shown.0, remaining) } {
                        WAIT_OBJECT_0 => Ok(()),
                        WAIT_TIMEOUT => Err(show_timeout()),
                        _ => Err(io::Error::last_os_error()),
                    }
                })();
            }
            if remaining == 0 {
                break Err(show_timeout());
            }
            thread::sleep(std::time::Duration::from_millis(60));
        };
        unsafe { ReleaseMutex(opener.0) };
        result
    }

    pub fn acknowledge(&self) {
        if let Some(shown) = &self.shown {
            let _ = shown.signal();
        }
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        if self.primary {
            unsafe { ReleaseMutex(self.singleton.0) };
        }
    }
}

fn show_timeout() -> io::Error {
    io::Error::new(
        io::ErrorKind::TimedOut,
        "SwitchEnvVar 已在运行，但主窗口未确认打开。",
    )
}

pub struct Listener {
    done: Arc<Handle>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = self.done.signal();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct TrayState {
    inbox: Inbox,
    title: &'static str,
    icon: HICON,
    taskbar_created: u32,
    has_icon: Cell<bool>,
    menu_open: Cell<bool>,
    groups: RefCell<Vec<TrayGroup>>,
}

pub struct Tray {
    callback: HWND,
    main: HWND,
    state: Box<TrayState>,
}

impl Tray {
    pub fn new(inbox: Inbox, title: &'static str) -> io::Result<Self> {
        let class_name = wide("SwitchEnvVar.CpuiPreview.Tray");
        let taskbar_created = unsafe { RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()) };
        if taskbar_created == 0 {
            return Err(io::Error::last_os_error());
        }
        let module = unsafe { GetModuleHandleW(null()) };
        // LoadIconW borrows the shared icon compiled from the original app.ico.
        let icon = unsafe { LoadIconW(module, APP_ICON_RESOURCE as *const u16) };
        if icon.is_null() {
            return Err(io::Error::last_os_error());
        }
        let mut state = Box::new(TrayState {
            inbox,
            title,
            icon,
            taskbar_created,
            has_icon: false.into(),
            menu_open: false.into(),
            groups: RefCell::new(Vec::new()),
        });
        let class = WNDCLASSW {
            lpfnWndProc: Some(tray_proc),
            hInstance: module,
            lpszClassName: class_name.as_ptr(),
            ..unsafe { zeroed() }
        };
        if unsafe { RegisterClassW(&class) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // A hidden top-level window receives Explorer's TaskbarCreated broadcast.
        let callback = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class_name.as_ptr(),
                class_name.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
                module,
                (&mut *state as *mut TrayState).cast(),
            )
        };
        if callback.is_null() {
            return Err(io::Error::last_os_error());
        }
        #[cfg(feature = "windows-integration")]
        if title != super::PREVIEW_TITLE {
            // Explorer is normally at medium integrity while the candidate is elevated.
            unsafe {
                ChangeWindowMessageFilterEx(callback, TRAY_MESSAGE, MSGFLT_ALLOW, null_mut());
                ChangeWindowMessageFilterEx(callback, taskbar_created, MSGFLT_ALLOW, null_mut());
            }
        }
        let tray = Self {
            callback,
            main: null_mut(),
            state,
        };
        tray.ensure_icon();
        Ok(tray)
    }

    pub fn observe_main(&mut self, main: HWND) {
        if self.main.is_null()
            && unsafe {
                SetWindowSubclass(
                    main,
                    Some(main_proc),
                    MAIN_SUBCLASS,
                    (&*self.state as *const TrayState) as usize,
                )
            } != 0
        {
            self.main = main;
            unsafe {
                SendMessageW(
                    main,
                    WM_SETICON,
                    ICON_SMALL as WPARAM,
                    self.state.icon as LPARAM,
                );
                SendMessageW(
                    main,
                    WM_SETICON,
                    ICON_BIG as WPARAM,
                    self.state.icon as LPARAM,
                );
            }
        }
    }

    pub fn ensure_icon(&self) {
        self.state.ensure_icon(self.callback);
    }

    pub fn restore_minimized(&self) {
        // CPUI draws a frame before showing a hidden window and skips frames while minimized.
        // Restore the native size before asking CPUI to reveal the window.
        if !self.main.is_null() && unsafe { IsIconic(self.main) } != 0 {
            unsafe { ShowWindow(self.main, SW_RESTORE) };
        }
    }

    pub fn has_icon(&self) -> bool {
        self.state.has_icon.get()
    }

    pub fn set_groups(&self, groups: Vec<TrayGroup>) {
        *self.state.groups.borrow_mut() = groups;
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        unsafe {
            if !self.main.is_null() {
                RemoveWindowSubclass(self.main, Some(main_proc), MAIN_SUBCLASS);
            }
            Shell_NotifyIconW(NIM_DELETE, &icon_data(self.callback));
            DestroyWindow(self.callback);
        }
    }
}

fn icon_data(window: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: window,
        uID: TRAY_ICON_ID,
        ..unsafe { zeroed() }
    }
}

unsafe extern "system" fn find_visible_menu(window: HWND, output: LPARAM) -> i32 {
    let mut name = [0u16; 7];
    let length = unsafe { GetClassNameW(window, name.as_mut_ptr(), name.len() as i32) };
    if length == 6
        && name[..6] == b"#32768".map(u16::from)
        && unsafe { IsWindowVisible(window) } != 0
    {
        unsafe {
            *(output as *mut HWND) = window;
        }
        return 0;
    }
    1
}

fn shell_covers_menu(popup: HWND, classes: &[Vec<u16>]) -> bool {
    let mut menu: RECT = unsafe { zeroed() };
    if unsafe { GetWindowRect(popup, &mut menu) } == 0 {
        return false;
    }
    for class in classes {
        let mut shell = null_mut();
        loop {
            shell = unsafe { FindWindowExW(null_mut(), shell, class.as_ptr(), null()) };
            if shell.is_null() {
                break;
            }
            let mut rect: RECT = unsafe { zeroed() };
            if unsafe { IsWindowVisible(shell) } == 0
                || unsafe { GetWindowRect(shell, &mut rect) } == 0
            {
                continue;
            }
            let left = rect.left.max(menu.left);
            let right = rect.right.min(menu.right);
            let top = rect.top.max(menu.top);
            let bottom = rect.bottom.min(menu.bottom);
            if left < right && top < bottom {
                let point = POINT {
                    x: left + (right - left) / 2,
                    y: top + (bottom - top) / 2,
                };
                if unsafe { GetAncestor(WindowFromPoint(point), GA_ROOT) } == shell {
                    return true;
                }
            }
        }
    }
    false
}

fn maintain_tray_menu_order(ui_thread: u32, dismissed: mpsc::Receiver<()>) {
    let classes = [
        "TopLevelWindowForOverflowXamlIsland",
        "NotifyIconOverflowWindow",
        "Shell_TrayWnd",
        "Shell_SecondaryTrayWnd",
    ]
    .map(wide);
    let mut popup: HWND = null_mut();
    let mut interval = Duration::from_millis(10);
    while let Err(mpsc::RecvTimeoutError::Timeout) = dismissed.recv_timeout(interval) {
        let first = popup.is_null();
        if first {
            unsafe {
                EnumThreadWindows(
                    ui_thread,
                    Some(find_visible_menu),
                    (&mut popup as *mut HWND) as LPARAM,
                );
            }
            if popup.is_null() {
                continue;
            }
            interval = Duration::from_millis(50);
        }
        // Explorer can re-order its already-topmost flyout after the initial
        // popup. Stop following this specific menu when it closes or loses focus.
        if unsafe { IsWindowVisible(popup) } == 0
            || unsafe { GetWindowThreadProcessId(popup, null_mut()) } != ui_thread
            || unsafe { GetWindowThreadProcessId(GetForegroundWindow(), null_mut()) } != ui_thread
        {
            return;
        }
        if !first && !shell_covers_menu(popup, &classes) {
            continue;
        }
        if !matches!(dismissed.try_recv(), Err(mpsc::TryRecvError::Empty)) {
            return;
        }
        unsafe {
            SetWindowPos(
                popup,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
            );
        }
    }
}

impl TrayState {
    fn ensure_icon(&self, window: HWND) {
        let mut icon = icon_data(window);
        icon.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
        icon.uCallbackMessage = TRAY_MESSAGE;
        icon.hIcon = self.icon;
        let title = wide(self.title);
        icon.szTip[..title.len()].copy_from_slice(&title);
        let added = unsafe {
            if Shell_NotifyIconW(NIM_MODIFY, &icon) != 0 {
                true
            } else if Shell_NotifyIconW(NIM_ADD, &icon) != 0 {
                icon.Anonymous.uVersion = NOTIFYICON_VERSION_4;
                Shell_NotifyIconW(NIM_SETVERSION, &icon);
                true
            } else {
                false
            }
        };
        self.has_icon.set(added);
    }

    fn menu(&self, window: HWND, position: LPARAM) {
        // Explorer can send both right-click notifications during the native menu loop.
        if self.menu_open.get() {
            return;
        }
        let groups = self.groups.borrow().clone();
        unsafe {
            let menu = CreatePopupMenu();
            if menu.is_null() {
                return;
            }
            self.menu_open.set(true);
            AppendMenuW(
                menu,
                MF_STRING,
                OPEN_ITEM,
                wide("打开 SwitchEnvVar").as_ptr(),
            );
            AppendMenuW(menu, MF_SEPARATOR, 0, null());
            for (i, group) in groups.iter().enumerate() {
                let flags = MF_STRING | if group.enabled { MF_CHECKED } else { 0 };
                AppendMenuW(
                    menu,
                    flags,
                    GROUP_ITEM_START + i,
                    wide(&group.name.replace('&', "&&")).as_ptr(),
                );
            }
            if groups.iter().any(|group| group.enabled) {
                AppendMenuW(
                    menu,
                    MF_STRING,
                    DISABLE_ALL_ITEM,
                    wide("停用全部配置组").as_ptr(),
                );
            }
            if !groups.is_empty() {
                AppendMenuW(menu, MF_SEPARATOR, 0, null());
            }
            AppendMenuW(
                menu,
                MF_STRING,
                QUIT_ITEM,
                wide("退出（保留当前环境）").as_ptr(),
            );
            let mut cursor = POINT { x: 0, y: 0 };
            if GetCursorPos(&mut cursor) == 0 {
                cursor.x = position as i16 as i32;
                cursor.y = (position >> 16) as i16 as i32;
            }
            SetForegroundWindow(window);
            // TrackPopupMenu runs a native modal loop until the menu is dismissed.
            let (dismissed, wait_for_dismissal) = mpsc::channel();
            let ui_thread = GetCurrentThreadId();
            let _ = thread::Builder::new()
                .name("tray-menu-order".into())
                .spawn(move || maintain_tray_menu_order(ui_thread, wait_for_dismissal));
            let selected = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON | TPM_NOANIMATION,
                cursor.x,
                cursor.y,
                0,
                window,
                null(),
            );
            let _ = dismissed.send(());
            DestroyMenu(menu);
            PostMessageW(window, WM_NULL, 0, 0);
            Shell_NotifyIconW(NIM_SETFOCUS, &icon_data(window));
            self.menu_open.set(false);
            match selected as usize {
                OPEN_ITEM => self.inbox.send(Command::Open),
                QUIT_ITEM => self.inbox.send(Command::Quit),
                DISABLE_ALL_ITEM => self.inbox.send(Command::DisableAllGroups),
                item if item >= GROUP_ITEM_START => {
                    if let Some(group) = groups.get(item - GROUP_ITEM_START) {
                        self.inbox.send(Command::ToggleGroup(group.id.clone()));
                    }
                }
                _ => {}
            }
        }
    }
}

unsafe extern "system" fn tray_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCCREATE {
        let create = unsafe { &*(lparam as *const CREATESTRUCTW) };
        unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize) };
    }
    let state = unsafe { (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const TrayState).as_ref() };
    if let Some(state) = state {
        if msg == state.taskbar_created {
            state.ensure_icon(hwnd);
            state.inbox.waker.wake();
            return 0;
        }
        if msg == TRAY_MESSAGE {
            match (lparam as u32) & 0xffff {
                NIN_KEYSELECT | WM_LBUTTONDBLCLK => state.inbox.send(Command::Open),
                WM_CONTEXTMENU | WM_RBUTTONUP => state.menu(hwnd, wparam as LPARAM),
                _ => {}
            }
            return 0;
        }
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

unsafe extern "system" fn main_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    state: usize,
) -> LRESULT {
    if msg == WM_SIZE && wparam == SIZE_MINIMIZED as usize {
        let state = unsafe { &*(state as *const TrayState) };
        state.inbox.send(Command::HideMinimized);
    } else if msg == WM_NCDESTROY {
        unsafe { RemoveWindowSubclass(hwnd, Some(main_proc), id) };
    }
    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}

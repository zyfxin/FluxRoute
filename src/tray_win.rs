//! Native Windows system tray icon, popup menu, and window show/hide helpers.
//! Built directly on Win32 `Shell_NotifyIconW` with zero extra runtime dependencies.

use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};

use crate::models::GatewayMode;

#[derive(Debug, Clone)]
pub struct TraySnapshot {
    pub mode: GatewayMode,
    pub system_proxy_enabled: bool,
    pub tun_enabled: bool,
    pub core_connected: bool,
    pub active_node_label: String,
}

impl Default for TraySnapshot {
    fn default() -> Self {
        Self {
            mode: GatewayMode::Rule,
            system_proxy_enabled: false,
            tun_enabled: false,
            core_connected: false,
            active_node_label: String::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    ShowWindow,
    ToggleSystemProxy,
    ToggleTun,
    SetMode(GatewayMode),
    QuitApp,
}

pub struct TrayController {
    snapshot: Arc<Mutex<TraySnapshot>>,
    #[cfg(target_os = "windows")]
    tray_hwnd: Arc<AtomicIsize>,
}

impl TrayController {
    pub fn start(main_hwnd: isize) -> (Self, mpsc::Receiver<TrayCommand>) {
        let (tx, rx) = mpsc::channel();
        let snapshot = Arc::new(Mutex::new(TraySnapshot::default()));
        let tray_hwnd = Arc::new(AtomicIsize::new(0));

        #[cfg(target_os = "windows")]
        {
            let snap_clone = snapshot.clone();
            let tray_hwnd_clone = tray_hwnd.clone();
            std::thread::Builder::new()
                .name("fluxroute-tray".to_string())
                .spawn(move || {
                    win_impl::run_tray_loop(main_hwnd, tray_hwnd_clone, snap_clone, tx);
                })
                .ok();
        }

        let _ = main_hwnd;
        (
            Self {
                snapshot,
                #[cfg(target_os = "windows")]
                tray_hwnd,
            },
            rx,
        )
    }

    pub fn update_snapshot(&self, next: TraySnapshot) {
        if let Ok(mut guard) = self.snapshot.lock() {
            *guard = next;
        }
        #[cfg(target_os = "windows")]
        {
            let raw = self.tray_hwnd.load(Ordering::Acquire);
            if raw != 0 {
                win_impl::post_update_tip(raw);
            }
        }
    }

    pub fn shutdown(&self) {
        #[cfg(target_os = "windows")]
        {
            let raw = self.tray_hwnd.swap(0, Ordering::AcqRel);
            if raw != 0 {
                win_impl::post_shutdown(raw);
            }
        }
    }
}

impl Drop for TrayController {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub fn hide_window_to_tray(main_hwnd: isize) {
    #[cfg(target_os = "windows")]
    win_impl::hide_window(main_hwnd);
    #[cfg(not(target_os = "windows"))]
    let _ = main_hwnd;
}

pub fn restore_window_from_tray(main_hwnd: isize) {
    #[cfg(target_os = "windows")]
    win_impl::restore_window(main_hwnd);
    #[cfg(not(target_os = "windows"))]
    let _ = main_hwnd;
}

/// Acquires the single-instance mutex. Returns `true` if this is the primary instance,
/// or `false` if another FluxRoute is already running (in which case its window is brought to front).
pub fn acquire_single_instance_or_focus_existing() -> bool {
    #[cfg(target_os = "windows")]
    {
        win_impl::acquire_single_instance_or_focus()
    }
    #[cfg(not(target_os = "windows"))]
    true
}

/// Releases the single-instance mutex early (used right before elevating as Admin or applying updates).
pub fn release_single_instance_lock() {
    #[cfg(target_os = "windows")]
    win_impl::release_single_instance_mutex();
}

#[cfg(target_os = "windows")]
mod win_impl {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicIsize, Ordering};
    use std::sync::{Arc, Mutex, mpsc};

    use windows::Win32::Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT,
        POINT, WPARAM,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::Win32::UI::Shell::{
        NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
        Shell_NotifyIconW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu,
        DestroyWindow, DispatchMessageW, FindWindowW, GWLP_USERDATA, GetCursorPos, GetMessageW,
        GetWindowLongPtrW, HICON, IDI_APPLICATION, IMAGE_ICON, IsIconic, LR_DEFAULTCOLOR,
        LoadIconW, LoadImageW, MF_CHECKED, MF_GRAYED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG,
        PostMessageW, PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SW_HIDE, SW_RESTORE,
        SW_SHOW, SetForegroundWindow, SetMenuDefaultItem, SetWindowLongPtrW, ShowWindow,
        ShowWindowAsync, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON,
        TrackPopupMenu, TranslateMessage, WINDOW_EX_STYLE, WM_APP, WM_CONTEXTMENU,
        WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NCDESTROY, WM_NULL, WM_RBUTTONUP, WNDCLASSW,
        WS_OVERLAPPED,
    };
    use windows::core::{PCWSTR, w};

    static SINGLE_INSTANCE_HANDLE: AtomicIsize = AtomicIsize::new(0);

    pub fn acquire_single_instance_or_focus() -> bool {
        unsafe {
            let Ok(handle) = CreateMutexW(None, false, w!("Local\\FluxRoute_SingleInstance_Mutex"))
            else {
                return true;
            };
            if GetLastError() == ERROR_ALREADY_EXISTS {
                let _ = CloseHandle(handle);
                if let Ok(hwnd) = FindWindowW(PCWSTR::null(), w!("FluxRoute · 智能代理路由"))
                    && !hwnd.is_invalid()
                {
                    let _ = ShowWindow(hwnd, SW_SHOW);
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                    let _ = SetForegroundWindow(hwnd);
                }
                return false;
            }
            SINGLE_INSTANCE_HANDLE.store(handle.0 as isize, Ordering::Release);
            true
        }
    }

    pub fn release_single_instance_mutex() {
        let raw = SINGLE_INSTANCE_HANDLE.swap(0, Ordering::AcqRel);
        if raw != 0 {
            unsafe {
                let _ = CloseHandle(HANDLE(raw as *mut c_void));
            }
        }
    }

    use super::{TrayCommand, TraySnapshot};
    use crate::models::GatewayMode;

    const WM_TRAY_ICON: u32 = WM_APP + 1;
    const WM_APP_UPDATE_TIP: u32 = WM_APP + 2;
    const WM_APP_SHUTDOWN: u32 = WM_APP + 3;
    const TRAY_ICON_UID: u32 = 1001;

    const CMD_SHOW: usize = 101;
    const CMD_MODE_RULE: usize = 201;
    const CMD_MODE_GLOBAL: usize = 202;
    const CMD_MODE_ONLY_APPS: usize = 203;
    const CMD_MODE_DIRECT: usize = 204;
    const CMD_TOGGLE_SYS_PROXY: usize = 301;
    const CMD_TOGGLE_TUN: usize = 302;
    const CMD_QUIT: usize = 999;

    struct TrayThreadState {
        main_hwnd: isize,
        hicon: HICON,
        owns_icon: bool,
        taskbar_created_msg: u32,
        snapshot: Arc<Mutex<TraySnapshot>>,
        tx: mpsc::Sender<TrayCommand>,
    }

    pub fn hide_window(main_hwnd: isize) {
        if main_hwnd == 0 {
            return;
        }
        let hwnd = HWND(main_hwnd as *mut c_void);
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }

    pub fn restore_window(main_hwnd: isize) {
        if main_hwnd == 0 {
            return;
        }
        let hwnd = HWND(main_hwnd as *mut c_void);
        unsafe {
            let _ = ShowWindowAsync(hwnd, SW_SHOW);
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindowAsync(hwnd, SW_RESTORE);
            }
            let _ = SetForegroundWindow(hwnd);
        }
    }

    pub fn post_update_tip(tray_hwnd: isize) {
        let hwnd = HWND(tray_hwnd as *mut c_void);
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_APP_UPDATE_TIP, WPARAM(0), LPARAM(0));
        }
    }

    pub fn post_shutdown(tray_hwnd: isize) {
        let hwnd = HWND(tray_hwnd as *mut c_void);
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_APP_SHUTDOWN, WPARAM(0), LPARAM(0));
        }
    }

    fn to_wide_null(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn fill_tip(buf: &mut [u16; 128], text: &str) {
        buf.fill(0);
        for (slot, ch) in buf.iter_mut().take(127).zip(text.encode_utf16()) {
            *slot = ch;
        }
    }

    fn format_tooltip(snap: &TraySnapshot) -> String {
        let mut parts = vec![format!("FluxRoute · {}", snap.mode.title())];
        if snap.tun_enabled {
            parts.push("TUN".to_string());
        }
        if snap.system_proxy_enabled {
            parts.push("系统代理".to_string());
        }
        if !snap.active_node_label.is_empty() {
            parts.push(snap.active_node_label.clone());
        }
        parts.join(" · ")
    }

    fn load_tray_icon(hinstance: HINSTANCE) -> (HICON, bool) {
        unsafe {
            // Resource ID 1 matches `1 ICON "icon.ico"` in resources/app.rc
            if let Ok(handle) = LoadImageW(
                Some(hinstance),
                PCWSTR(1usize as *const u16),
                IMAGE_ICON,
                32,
                32,
                LR_DEFAULTCOLOR,
            ) && !handle.is_invalid()
            {
                return (HICON(handle.0), true);
            }
            let fallback = LoadIconW(None, IDI_APPLICATION).unwrap_or_default();
            (fallback, false)
        }
    }

    fn add_tray_icon(hwnd: HWND, state: &TrayThreadState) {
        let tip = state
            .snapshot
            .lock()
            .map(|s| format_tooltip(&s))
            .unwrap_or_else(|_| "FluxRoute · 智能代理路由".to_string());

        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_ICON_UID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: WM_TRAY_ICON,
            hIcon: state.hicon,
            ..Default::default()
        };
        fill_tip(&mut nid.szTip, &tip);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_ADD, &nid);
        }
    }

    fn update_tray_tooltip(hwnd: HWND, state: &TrayThreadState) {
        let tip = state
            .snapshot
            .lock()
            .map(|s| format_tooltip(&s))
            .unwrap_or_else(|_| "FluxRoute".to_string());

        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_ICON_UID,
            uFlags: NIF_TIP,
            ..Default::default()
        };
        fill_tip(&mut nid.szTip, &tip);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    fn remove_tray_icon(hwnd: HWND) {
        let nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_ICON_UID,
            ..Default::default()
        };
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        }
    }

    fn show_context_menu(hwnd: HWND, state: &TrayThreadState) {
        let snap = state
            .snapshot
            .lock()
            .map(|s| s.clone())
            .unwrap_or_default();

        unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return;
            };

            let append_item = |id: usize, text: &str, checked: bool, disabled: bool| {
                let wide = to_wide_null(text);
                let mut flags = MF_STRING;
                if checked {
                    flags |= MF_CHECKED;
                } else {
                    flags |= MF_UNCHECKED;
                }
                if disabled {
                    flags |= MF_GRAYED;
                }
                let _ = AppendMenuW(menu, flags, id, PCWSTR(wide.as_ptr()));
            };
            let append_sep = || {
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            };

            append_item(CMD_SHOW, "显示主窗口 (FluxRoute)", false, false);
            let _ = SetMenuDefaultItem(menu, CMD_SHOW as u32, 0);

            append_sep();
            let status_line = if !snap.core_connected {
                "内核状态：未连接".to_string()
            } else if snap.active_node_label.is_empty() {
                format!("当前模式：{}", snap.mode.title())
            } else {
                format!("当前节点：{}", snap.active_node_label)
            };
            append_item(0, &status_line, false, true);

            append_sep();
            append_item(
                CMD_MODE_RULE,
                "规则分流",
                snap.mode == GatewayMode::Rule,
                false,
            );
            append_item(
                CMD_MODE_GLOBAL,
                "全局代理",
                snap.mode == GatewayMode::Global,
                false,
            );
            append_item(
                CMD_MODE_ONLY_APPS,
                "仅指定进程",
                snap.mode == GatewayMode::OnlyConfiguredApps,
                false,
            );
            append_item(
                CMD_MODE_DIRECT,
                "全部直连",
                snap.mode == GatewayMode::Direct,
                false,
            );

            append_sep();
            append_item(
                CMD_TOGGLE_SYS_PROXY,
                "Windows 系统代理",
                snap.system_proxy_enabled,
                false,
            );
            append_item(
                CMD_TOGGLE_TUN,
                "TUN 虚拟网卡 (TUN 模式)",
                snap.tun_enabled,
                false,
            );

            append_sep();
            append_item(CMD_QUIT, "退出 FluxRoute", false, false);

            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = SetForegroundWindow(hwnd);

            let cmd = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_LEFTALIGN | TPM_BOTTOMALIGN,
                pt.x,
                pt.y,
                Some(0),
                hwnd,
                None,
            );
            let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(menu);

            match cmd.0 as usize {
                CMD_SHOW => {
                    restore_window(state.main_hwnd);
                    let _ = state.tx.send(TrayCommand::ShowWindow);
                }
                CMD_MODE_RULE => {
                    let _ = state.tx.send(TrayCommand::SetMode(GatewayMode::Rule));
                }
                CMD_MODE_GLOBAL => {
                    let _ = state.tx.send(TrayCommand::SetMode(GatewayMode::Global));
                }
                CMD_MODE_ONLY_APPS => {
                    let _ = state
                        .tx
                        .send(TrayCommand::SetMode(GatewayMode::OnlyConfiguredApps));
                }
                CMD_MODE_DIRECT => {
                    let _ = state.tx.send(TrayCommand::SetMode(GatewayMode::Direct));
                }
                CMD_TOGGLE_SYS_PROXY => {
                    let _ = state.tx.send(TrayCommand::ToggleSystemProxy);
                }
                CMD_TOGGLE_TUN => {
                    let _ = state.tx.send(TrayCommand::ToggleTun);
                }
                CMD_QUIT => {
                    let _ = state.tx.send(TrayCommand::QuitApp);
                }
                _ => {}
            }
        }
    }

    unsafe extern "system" fn tray_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut TrayThreadState;
        if !ptr.is_null() {
            let state = unsafe { &*ptr };
            if msg == state.taskbar_created_msg && state.taskbar_created_msg != 0 {
                add_tray_icon(hwnd, state);
                return LRESULT(0);
            }
            match msg {
                WM_TRAY_ICON => {
                    let event = (lparam.0 & 0xffff) as u32;
                    match event {
                        WM_LBUTTONUP | WM_LBUTTONDBLCLK => {
                            restore_window(state.main_hwnd);
                            let _ = state.tx.send(TrayCommand::ShowWindow);
                        }
                        WM_RBUTTONUP | WM_CONTEXTMENU => {
                            show_context_menu(hwnd, state);
                        }
                        _ => {}
                    }
                    return LRESULT(0);
                }
                WM_APP_UPDATE_TIP => {
                    update_tray_tooltip(hwnd, state);
                    return LRESULT(0);
                }
                WM_APP_SHUTDOWN => {
                    remove_tray_icon(hwnd);
                    unsafe {
                        let _ = DestroyWindow(hwnd);
                        PostQuitMessage(0);
                    }
                    return LRESULT(0);
                }
                WM_NCDESTROY => {
                    unsafe {
                        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                        let boxed = Box::from_raw(ptr);
                        if boxed.owns_icon && !boxed.hicon.is_invalid() {
                            let _ = DestroyIcon(boxed.hicon);
                        }
                    }
                    return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
                }
                _ => {}
            }
        }
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    pub fn run_tray_loop(
        main_hwnd: isize,
        tray_hwnd_slot: Arc<AtomicIsize>,
        snapshot: Arc<Mutex<TraySnapshot>>,
        tx: mpsc::Sender<TrayCommand>,
    ) {
        unsafe {
            let Ok(hmodule) = GetModuleHandleW(None) else {
                return;
            };
            let hinstance = HINSTANCE(hmodule.0);
            let class_name = w!("FluxRouteTrayWindowClass");

            let wc = WNDCLASSW {
                lpfnWndProc: Some(tray_wnd_proc),
                hInstance: hinstance,
                lpszClassName: class_name,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);

            let Ok(hwnd) = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class_name,
                w!("FluxRouteTray"),
                WS_OVERLAPPED,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(hinstance),
                None,
            ) else {
                return;
            };

            let (hicon, owns_icon) = load_tray_icon(hinstance);
            let taskbar_created_msg = RegisterWindowMessageW(w!("TaskbarCreated"));

            let state = Box::new(TrayThreadState {
                main_hwnd,
                hicon,
                owns_icon,
                taskbar_created_msg,
                snapshot,
                tx,
            });
            let state_ptr = Box::into_raw(state);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);

            add_tray_icon(hwnd, &*state_ptr);
            tray_hwnd_slot.store(hwnd.0 as isize, Ordering::Release);

            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            tray_hwnd_slot.store(0, Ordering::Release);
        }
    }
}

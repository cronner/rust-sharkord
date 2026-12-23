//! Windows system tray icon and "start with Windows" support.
//!
//! The tray icon runs on its own small Win32 message-loop thread with a
//! hidden window. A left click sends `TrayEvent::Show` to the UI thread; the
//! right-click menu can open the window or quit the app. The icon shows a red
//! badge while there are unread messages, and `notify` shows a Windows balloon
//! notification whose click opens the message's channel.

use std::sync::mpsc::Receiver;
use std::thread::JoinHandle;

use eframe::egui;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayEvent {
    Show,
    /// Open a channel or thread (from a clicked Windows notification).
    Open {
        channel_id: i64,
        message_id: Option<i64>,
        thread_parent_id: Option<i64>,
    },
    Quit,
}

/// One Windows notification shown from the tray icon.
#[derive(Debug, Clone)]
pub struct TrayNotification {
    pub title: String,
    pub body: String,
    /// Let Windows play its notification sound.
    pub sound: bool,
    pub channel_id: Option<i64>,
    pub message_id: Option<i64>,
    /// Set for replies shown in a thread, so a click opens that thread.
    pub thread_parent_id: Option<i64>,
}

pub struct Tray {
    rx: Receiver<TrayEvent>,
    #[cfg(windows)]
    hwnd: isize,
    thread: Option<JoinHandle<()>>,
}

impl Tray {
    /// Create the tray icon. Fails if Windows cannot create the icon.
    pub fn new(ctx: &egui::Context) -> Result<Self, String> {
        #[cfg(windows)]
        {
            windows_impl::create(ctx)
        }
        #[cfg(not(windows))]
        {
            let _ = ctx;
            Err("systembakken virker kun på Windows".to_string())
        }
    }

    pub fn try_recv(&self) -> Option<TrayEvent> {
        self.rx.try_recv().ok()
    }

    /// Update the unread badge and tooltip on the tray icon.
    pub fn set_unread(&self, unread: i64) {
        #[cfg(windows)]
        {
            windows_impl::set_unread(self.hwnd, unread);
        }
        #[cfg(not(windows))]
        {
            let _ = (self, unread);
        }
    }

    /// Show a Windows notification from the tray icon.
    pub fn notify(&self, notification: TrayNotification) {
        #[cfg(windows)]
        {
            windows_impl::notify(self.hwnd, notification);
        }
        #[cfg(not(windows))]
        {
            let _ = (self, notification);
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        #[cfg(windows)]
        windows_impl::close(self.hwnd);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Ask egui to repaint and also wake the Win32 window. winit's request_repaint
/// does not deliver WM_PAINT while the window is hidden in the tray, so worker
/// threads use this to make the app handle new messages and show notifications.
pub fn wake_ui(ctx: &egui::Context) {
    ctx.request_repaint();
    #[cfg(windows)]
    windows_impl::wake_main_window();
}

/// Hide the main window in the system tray.
pub fn hide_main_window() {
    #[cfg(windows)]
    windows_impl::hide_main_window();
}

/// Put the main window back on screen after `hide_main_window`.
pub fn show_main_window() {
    #[cfg(windows)]
    windows_impl::show_main_window();
}

/// True when the app was started with `--tray` / `--minimized` (for example
/// by the Windows startup entry), so the window should stay hidden at first.
pub fn start_hidden_requested() -> bool {
    std::env::args().any(|arg| arg == "--tray" || arg == "--minimized")
}

/// Claim the per-user single-instance lock. Returns false when another
/// Sharkord instance is already running.
pub fn claim_single_instance() -> bool {
    #[cfg(windows)]
    {
        windows_impl::claim_single_instance()
    }
    #[cfg(not(windows))]
    {
        true
    }
}

/// Bring the already running instance to the front (or show it from the tray).
pub fn wake_existing_instance() -> bool {
    #[cfg(windows)]
    {
        windows_impl::wake_existing_instance()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Ask the already running instance to quit and wait for it to exit.
pub fn quit_existing_instance(timeout_ms: u32) -> bool {
    #[cfg(windows)]
    {
        windows_impl::quit_existing_instance(timeout_ms)
    }
    #[cfg(not(windows))]
    {
        let _ = timeout_ms;
        false
    }
}

/// Add or remove the current executable from the per-user Windows startup
/// list (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`). The startup
/// entry launches the app with `--tray`, so it starts in the system tray.
pub fn set_autostart(enabled: bool) -> Result<(), String> {
    #[cfg(windows)]
    {
        windows_impl::set_autostart(enabled)
    }
    #[cfg(not(windows))]
    {
        let _ = enabled;
        Err("opstart med Windows virker kun på Windows".to_string())
    }
}

#[cfg(windows)]
mod windows_impl {
    use std::ffi::c_void;
    use std::mem::size_of;
    use std::ptr::null_mut;
    use std::sync::mpsc::{self, Sender};
    use std::sync::Mutex;
    use std::time::Duration;

    use eframe::egui;

    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{
        BOOL, CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, HINSTANCE, HWND,
        LPARAM, LRESULT, POINT, RECT, WPARAM,
    };
    use windows::Win32::Graphics::Gdi::{
        CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
        DIB_RGB_COLORS, HGDIOBJ,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Threading::{
        CreateMutexW, OpenMutexW, WaitForSingleObject, SYNCHRONIZATION_SYNCHRONIZE,
    };
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyW, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW, HKEY,
        HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ,
    };
    use windows::Win32::UI::Shell::{
        Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIIF_LARGE_ICON,
        NIIF_NOSOUND, NIIF_RESPECT_QUIET_TIME, NIIF_USER, NIM_ADD, NIM_DELETE, NIM_MODIFY,
        NIN_BALLOONUSERCLICK, NOTIFYICONDATAW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
        DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, FindWindowW, GetCursorPos,
        GetMessageW, GetWindowLongPtrW, GetWindowPlacement, IsWindow, KillTimer,
        LoadCursorW, MF_SEPARATOR, MF_STRING, MSG, PostMessageW, PostQuitMessage, RegisterClassW,
        RegisterWindowMessageW, SetForegroundWindow, SetTimer, SetWindowLongPtrW,
        SetWindowPlacement, SetWindowPos, ShowWindow, TrackPopupMenu, TranslateMessage,
        GWL_EXSTYLE, GWLP_USERDATA, HICON, ICONINFO, IDC_ARROW, SWP_FRAMECHANGED, SWP_NOACTIVATE,
        SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE, SW_RESTORE, SW_SHOWMAXIMIZED,
        SW_SHOWNOACTIVATE, SW_SHOWNORMAL, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RETURNCMD,
        TPM_RIGHTBUTTON, WINDOWPLACEMENT, WINDOWPLACEMENT_FLAGS, WINDOW_EX_STYLE, WM_APP, WM_CLOSE,
        WM_CONTEXTMENU, WM_DESTROY, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NCDESTROY, WM_NULL,
        WM_PAINT, WM_RBUTTONUP, WM_TIMER, WNDCLASSW, WPF_RESTORETOMAXIMIZED, WS_EX_APPWINDOW,
        WS_EX_TOOLWINDOW, WS_OVERLAPPED,
    };

    use super::{Tray, TrayEvent, TrayNotification};

    const TRAY_ICON_ID: u32 = 1;
    const WM_TRAY_ICON: u32 = WM_APP + 1;
    const WM_TRAY_SHOW: u32 = WM_APP + 2;
    const WM_TRAY_QUIT: u32 = WM_APP + 3;
    const WM_TRAY_UNREAD: u32 = WM_APP + 4;
    const WM_TRAY_NOTIFY: u32 = WM_APP + 5;
    const TRAY_TIMER_READD: usize = 1;
    const MENU_SHOW: usize = 1;
    const MENU_QUIT: usize = 2;
    const TRAY_ICON_SIZE: i32 = 32;
    const INSTANCE_MUTEX: &str = "Local\\SharkordDesktopClient";

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    struct TrayShared {
        tx: Sender<TrayEvent>,
        ctx: egui::Context,
        hicon: HICON,
        hicon_badge: HICON,
        unread: i64,
        taskbar_created: u32,
        /// The eframe window; posting WM_PAINT to it wakes egui while hidden.
        main_hwnd: isize,
        /// Channel/message/thread to open when the visible notification is clicked.
        pending_click: Option<(Option<i64>, Option<i64>, Option<i64>)>,
    }

    impl TrayShared {
        fn current_hicon(&self) -> HICON {
            if self.unread > 0 {
                self.hicon_badge
            } else {
                self.hicon
            }
        }
    }

    impl Drop for TrayShared {
        fn drop(&mut self) {
            // SAFETY: both HICONs were created by create_hicon and are owned by this
            // TrayShared; DestroyIcon frees each once.
            unsafe {
                let _ = DestroyIcon(self.hicon);
                let _ = DestroyIcon(self.hicon_badge);
            }
        }
    }

    fn set_wide_field<const N: usize>(field: &mut [u16; N], text: &str) {
        for slot in field.iter_mut() {
            *slot = 0;
        }
        for (slot, unit) in field.iter_mut().take(N - 1).zip(text.encode_utf16()) {
            *slot = unit;
        }
    }

    fn tray_tip(unread: i64) -> String {
        if unread <= 0 {
            "Sharkord".to_string()
        } else if unread == 1 {
            crate::lang::tr(
                "Sharkord – 1 ulæst besked",
                "Sharkord – 1 unread message",
            )
            .to_string()
        } else {
            crate::tr_fmt!(
                "Sharkord – {} ulæste beskeder",
                "Sharkord – {} unread messages",
                unread
            )
        }
    }

    fn notify_icon(hwnd: HWND, hicon: HICON, unread: i64) -> NOTIFYICONDATAW {
        let mut nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_ICON_ID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: WM_TRAY_ICON,
            hIcon: hicon,
            ..Default::default()
        };
        set_wide_field(&mut nid.szTip, &tray_tip(unread));
        nid
    }

    // SAFETY: `hwnd` must be the live tray window and `shared` its TrayShared;
    // the NOTIFYICONDATAW is fully initialized for NIM_ADD.
    unsafe fn add_icon(hwnd: HWND, shared: &TrayShared) -> bool {
        let nid = notify_icon(hwnd, shared.current_hicon(), shared.unread);
        Shell_NotifyIconW(NIM_ADD, &nid).as_bool()
    }

    // SAFETY: same as add_icon: live tray window and its TrayShared; the icon
    // handle belongs to `shared` and the struct size is set for NIM_MODIFY.
    unsafe fn modify_icon(hwnd: HWND, shared: &TrayShared) {
        let mut nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_ICON_ID,
            uFlags: NIF_ICON | NIF_TIP,
            hIcon: shared.current_hicon(),
            ..Default::default()
        };
        set_wide_field(&mut nid.szTip, &tray_tip(shared.unread));
        let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
    }

    // SAFETY: `hwnd` must be the tray window; NIM_DELETE only needs the window,
    // icon id and struct size.
    unsafe fn remove_icon(hwnd: HWND) {
        let nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_ICON_ID,
            ..Default::default()
        };
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
    }

    // SAFETY: live tray window and TrayShared; the notification strings are
    // copied into the fixed arrays of NOTIFYICONDATAW before the call.
    unsafe fn show_balloon(hwnd: HWND, shared: &TrayShared, notification: &TrayNotification) {
        let mut flags = NIIF_USER | NIIF_LARGE_ICON | NIIF_RESPECT_QUIET_TIME;
        if !notification.sound {
            flags |= NIIF_NOSOUND;
        }
        let mut nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_ICON_ID,
            uFlags: NIF_INFO,
            dwInfoFlags: flags,
            hBalloonIcon: shared.current_hicon(),
            ..Default::default()
        };
        set_wide_field(&mut nid.szInfoTitle, &notification.title);
        set_wide_field(&mut nid.szInfo, &notification.body);
        if !Shell_NotifyIconW(NIM_MODIFY, &nid).as_bool() {
            let mut fallback = NIIF_INFO | NIIF_RESPECT_QUIET_TIME;
            if !notification.sound {
                fallback |= NIIF_NOSOUND;
            }
            nid.dwInfoFlags = fallback;
            nid.hBalloonIcon = HICON::default();
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    // SAFETY: the RGBA buffer is checked to hold `pixels * 4` bytes; the
    // CreateDIBSection bits stay valid while the bitmap exists and are written
    // for exactly that size, the mask bitmap reads `mask_bits` for its stride,
    // and both GDI objects are deleted after CreateIconIndirect.
    unsafe fn create_hicon(rgba: &[u8], size: i32) -> Result<HICON, String> {
        let pixels = (size as usize) * (size as usize);
        if size <= 0 || rgba.len() < pixels * 4 {
            return Err("ugyldig ikonbuffer".to_string());
        }
        let mut bmi = BITMAPINFO::default();
        bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = size;
        bmi.bmiHeader.biHeight = -size; // top-down
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB.0;

        let mut bits: *mut c_void = null_mut();
        let hbm_color = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
            .map_err(|e| format!("CreateDIBSection: {e}"))?;
        if bits.is_null() {
            let _ = DeleteObject(HGDIOBJ(hbm_color.0));
            return Err("CreateDIBSection gav ingen pixels".to_string());
        }
        let dst = std::slice::from_raw_parts_mut(bits as *mut u8, pixels * 4);
        for i in 0..pixels {
            let r = rgba[i * 4] as u32;
            let g = rgba[i * 4 + 1] as u32;
            let b = rgba[i * 4 + 2] as u32;
            let a = rgba[i * 4 + 3] as u32;
            // 32-bit icons use premultiplied BGRA pixels.
            dst[i * 4] = (b * a / 255) as u8;
            dst[i * 4 + 1] = (g * a / 255) as u8;
            dst[i * 4 + 2] = (r * a / 255) as u8;
            dst[i * 4 + 3] = a as u8;
        }

        let mask_stride = (((size + 15) / 16) * 2) as usize;
        let mask_bits = vec![0u8; (size as usize) * mask_stride];
        let hbm_mask = CreateBitmap(
            size,
            size,
            1,
            1,
            Some(mask_bits.as_ptr() as *const c_void),
        );
        if hbm_mask.0.is_null() {
            let _ = DeleteObject(HGDIOBJ(hbm_color.0));
            return Err("CreateBitmap fejlede".to_string());
        }
        let info = ICONINFO {
            fIcon: BOOL(1),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: hbm_mask,
            hbmColor: hbm_color,
        };
        let icon = CreateIconIndirect(&info);
        let _ = DeleteObject(HGDIOBJ(hbm_mask.0));
        let _ = DeleteObject(HGDIOBJ(hbm_color.0));
        icon.map_err(|e| format!("CreateIconIndirect: {e}"))
    }

    // SAFETY: `shared.main_hwnd` is the main window saved at tray start (0 is
    // skipped); PostMessageW only queues WM_PAINT to it.
    unsafe fn send_event(shared: &TrayShared, event: TrayEvent) {
        let _ = shared.tx.send(event);
        shared.ctx.request_repaint();
        if shared.main_hwnd != 0 {
            // winit's request_redraw does not deliver WM_PAINT to an invisible
            // window, so wake the event loop explicitly.
            let _ = PostMessageW(
                HWND(shared.main_hwnd as *mut c_void),
                WM_PAINT,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }

    // SAFETY: `hwnd` is the live tray window; the popup menu is created and
    // destroyed in this call, and TrackPopupMenu runs a nested loop during
    // which TrayShared is not touched.
    unsafe fn show_menu(hwnd: HWND, tx: Sender<TrayEvent>, ctx: egui::Context, unread: i64) {
        let Ok(menu) = CreatePopupMenu() else {
            return;
        };
        let open_text = if unread <= 0 {
            crate::lang::tr("Åbn Sharkord", "Open Sharkord").to_string()
        } else if unread == 1 {
            crate::lang::tr("Åbn Sharkord (1 ulæst)", "Open Sharkord (1 unread)").to_string()
        } else {
            crate::tr_fmt!(
                "Åbn Sharkord ({} ulæste)",
                "Open Sharkord ({} unread)",
                unread
            )
        };
        let open = wide(&open_text);
        let quit = wide(crate::lang::tr("Afslut Sharkord", "Quit Sharkord"));
        let _ = AppendMenuW(menu, MF_STRING, MENU_SHOW, PCWSTR(open.as_ptr()));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR(std::ptr::null()));
        let _ = AppendMenuW(menu, MF_STRING, MENU_QUIT, PCWSTR(quit.as_ptr()));

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let command = TrackPopupMenu(
            menu,
            TPM_RIGHTBUTTON | TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RETURNCMD,
            pt.x,
            pt.y,
            0,
            hwnd,
            None,
        );
        let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);

        // Do not touch TrayShared here: TrackPopupMenu runs a nested message loop,
        // so the window and TrayShared may have been destroyed while the menu was open.
        match command.0 as usize {
            MENU_SHOW => {
                let _ = tx.send(TrayEvent::Show);
                super::wake_ui(&ctx);
            }
            MENU_QUIT => {
                let _ = tx.send(TrayEvent::Quit);
                super::wake_ui(&ctx);
            }
            _ => {}
        }
    }

    // SAFETY: Windows calls this procedure for the window created in
    // tray_thread; GWLP_USERDATA holds a live TrayShared pointer until
    // WM_NCDESTROY drops the box and clears the slot. Only WM_TRAY_NOTIFY
    // carries a pointer (from notify); the other messages are values sent
    // by Windows or posted by this module.
    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const TrayShared;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        let shared = &mut *(ptr as *mut TrayShared);

        if msg == WM_TRAY_SHOW || msg == WM_TRAY_QUIT {
            let event = if msg == WM_TRAY_SHOW {
                TrayEvent::Show
            } else {
                TrayEvent::Quit
            };
            send_event(shared, event);
            return LRESULT(0);
        }
        if msg == WM_TRAY_UNREAD {
            let unread = wparam.0 as i64;
            if shared.unread != unread {
                shared.unread = unread;
                modify_icon(hwnd, shared);
            }
            return LRESULT(0);
        }
        if msg == WM_TRAY_NOTIFY {
            let notification = Box::from_raw(lparam.0 as *mut TrayNotification);
            shared.pending_click = Some((
                notification.channel_id,
                notification.message_id,
                notification.thread_parent_id,
            ));
            show_balloon(hwnd, shared, &notification);
            return LRESULT(0);
        }
        if msg == WM_TRAY_ICON {
            match lparam.0 as u32 {
                WM_LBUTTONUP | WM_LBUTTONDBLCLK => send_event(shared, TrayEvent::Show),
                WM_RBUTTONUP | WM_CONTEXTMENU => {
                    show_menu(
                        hwnd,
                        shared.tx.clone(),
                        shared.ctx.clone(),
                        shared.unread,
                    );
                }
                NIN_BALLOONUSERCLICK => {
                    let target = shared.pending_click.take();
                    match target {
                        Some((Some(channel_id), message_id, thread_parent_id)) => send_event(
                            shared,
                            TrayEvent::Open {
                                channel_id,
                                message_id,
                                thread_parent_id,
                            },
                        ),
                        _ => send_event(shared, TrayEvent::Show),
                    }
                }
                _ => {}
            }
            return LRESULT(0);
        }
        if msg == WM_TIMER && wparam.0 == TRAY_TIMER_READD {
            if add_icon(hwnd, shared) {
                let _ = KillTimer(hwnd, TRAY_TIMER_READD);
            }
            return LRESULT(0);
        }
        if shared.taskbar_created != 0 && msg == shared.taskbar_created {
            // Explorer restarted: put the icon back, retrying if the taskbar is not ready yet.
            if !add_icon(hwnd, shared) {
                let _ = SetTimer(hwnd, TRAY_TIMER_READD, 1000, None);
            }
            return LRESULT(0);
        }
        match msg {
            WM_CLOSE => {
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_DESTROY => {
                remove_icon(hwnd);
                PostQuitMessage(0);
                LRESULT(0)
            }
            WM_NCDESTROY => {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(ptr as *mut TrayShared));
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    fn tray_thread(
        ctx: egui::Context,
        tx: Sender<TrayEvent>,
        ready: Sender<Result<isize, String>>,
    ) {
        // SAFETY: this thread owns the hidden tray window and its message loop;
        // every handle is created and checked here, `shared` lives until
        // WM_NCDESTROY, and callbacks run on this thread's loop.
        unsafe {
            let rgba = crate::branding::tray_icon_rgba();
            let hicon = match create_hicon(&rgba, TRAY_ICON_SIZE) {
                Ok(icon) => icon,
                Err(err) => {
                    let _ = ready.send(Err(err));
                    return;
                }
            };
            let badge_rgba = crate::branding::tray_icon_badge_rgba();
            let hicon_badge = match create_hicon(&badge_rgba, TRAY_ICON_SIZE) {
                Ok(icon) => icon,
                Err(err) => {
                    let _ = DestroyIcon(hicon);
                    let _ = ready.send(Err(err));
                    return;
                }
            };
            let module = match GetModuleHandleW(None) {
                Ok(module) => module,
                Err(err) => {
                    let _ = DestroyIcon(hicon);
                    let _ = DestroyIcon(hicon_badge);
                    let _ = ready.send(Err(format!("GetModuleHandleW: {err}")));
                    return;
                }
            };
            let instance = HINSTANCE(module.0);
            let class_name = wide("SharkordTrayWindow");
            let window_title = wide("Sharkord Tray");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wnd_proc),
                hInstance: instance,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: PCWSTR(class_name.as_ptr()),
                ..Default::default()
            };
            // Registration can fail if a previous tray thread already made the
            // class, which is harmless as long as CreateWindowExW succeeds.
            let _ = RegisterClassW(&wc);

            let hwnd = match CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                PCWSTR(class_name.as_ptr()),
                PCWSTR(window_title.as_ptr()),
                WS_OVERLAPPED,
                0,
                0,
                0,
                0,
                None,
                None,
                instance,
                None,
            ) {
                Ok(hwnd) => hwnd,
                Err(err) => {
                    let _ = DestroyIcon(hicon);
                    let _ = DestroyIcon(hicon_badge);
                    let _ = ready.send(Err(format!("CreateWindowExW: {err}")));
                    return;
                }
            };

            let taskbar_name = wide("TaskbarCreated");
            let taskbar_created = RegisterWindowMessageW(PCWSTR(taskbar_name.as_ptr()));
            let main_title = wide("Sharkord");
            let main_hwnd = FindWindowW(PCWSTR(std::ptr::null()), PCWSTR(main_title.as_ptr()))
                .map(|h| h.0 as isize)
                .unwrap_or(0);
            let shared = Box::into_raw(Box::new(TrayShared {
                tx,
                ctx,
                hicon,
                hicon_badge,
                unread: 0,
                taskbar_created,
                main_hwnd,
                pending_click: None,
            }));
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, shared as isize);
            if !add_icon(hwnd, &*shared) {
                let _ = DestroyWindow(hwnd);
                let _ = ready.send(Err("Shell_NotifyIconW kunne ikke oprette ikonet".to_string()));
                return;
            }
            let _ = ready.send(Ok(hwnd.0 as isize));

            let mut msg = MSG::default();
            loop {
                let result = GetMessageW(&mut msg, None, 0, 0);
                if result.0 <= 0 {
                    break;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    pub fn create(ctx: &egui::Context) -> Result<Tray, String> {
        let (tx, rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::channel::<Result<isize, String>>();
        let ctx = ctx.clone();
        let thread = std::thread::Builder::new()
            .name("sharkord-tray".to_string())
            .spawn(move || tray_thread(ctx, tx, ready_tx))
            .map_err(|e| format!("kunne ikke starte bakketråden: {e}"))?;
        let hwnd = match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(hwnd)) => hwnd,
            Ok(Err(err)) => return Err(err),
            Err(_) => return Err("bakkeikonet svarede ikke".to_string()),
        };
        Ok(Tray {
            rx,
            hwnd,
            thread: Some(thread),
        })
    }

    pub fn close(hwnd: isize) {
        if hwnd == 0 {
            return;
        }
        // SAFETY: `hwnd` is the tray window handle from Tray (0 is skipped);
        // PostMessageW only queues WM_CLOSE to that window.
        unsafe {
            let _ = PostMessageW(HWND(hwnd as *mut c_void), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }

    pub fn set_unread(hwnd: isize, unread: i64) {
        if hwnd == 0 {
            return;
        }
        let value = unread.clamp(0, 9999) as usize;
        // SAFETY: `hwnd` is the live tray window (0 is skipped); the unread count
        // is clamped and passed by value in WPARAM.
        unsafe {
            let _ = PostMessageW(
                HWND(hwnd as *mut c_void),
                WM_TRAY_UNREAD,
                WPARAM(value),
                LPARAM(0),
            );
        }
    }

    pub fn notify(hwnd: isize, notification: TrayNotification) {
        if hwnd == 0 {
            return;
        }
        let ptr = Box::into_raw(Box::new(notification));
        // SAFETY: the notification is boxed so its pointer stays valid until the
        // tray thread takes it back in WM_TRAY_NOTIFY; on a failed post the box is
        // reclaimed here.
        unsafe {
            if PostMessageW(
                HWND(hwnd as *mut c_void),
                WM_TRAY_NOTIFY,
                WPARAM(0),
                LPARAM(ptr as isize),
            )
            .is_err()
            {
                drop(Box::from_raw(ptr));
            }
        }
    }

    pub fn wake_main_window() {
        // SAFETY: find_main_window returns a live HWND or None; posting WM_PAINT
        // only wakes the event loop.
        unsafe {
            if let Some(hwnd) = find_main_window() {
                let _ = PostMessageW(hwnd, WM_PAINT, WPARAM(0), LPARAM(0));
            }
        }
    }

    /// Window state saved while the window is "hidden" in the tray.
    struct HiddenWindow {
        hwnd: isize,
        ex_style: isize,
        placement: WINDOWPLACEMENT,
    }

    static HIDDEN_WINDOW: Mutex<Option<HiddenWindow>> = Mutex::new(None);

    const OFFSCREEN: i32 = -32000;

    /// Hide the main window in the system tray.
    ///
    /// eframe 0.31 / winit 0.30 on Windows stopped painting a window that
    /// Windows reports as hidden or minimized: queued repaints never arrived,
    /// the event loop spun at 100 % CPU and tray events and quit were no longer
    /// handled. eframe 0.38 still uses winit 0.30, so keep the window visible
    /// to Windows, but take it off the taskbar and out of Alt+Tab and move it
    /// far off-screen.
    pub fn hide_main_window() {
        // SAFETY: all calls use the main window HWND from find_main_window and
        // fixed-size placement/rect values owned by this function; HIDDEN_WINDOW
        // keeps the saved state on the same UI thread for show_main_window.
        unsafe {
            let Some(hwnd) = find_main_window() else {
                return;
            };
            let mut placement = WINDOWPLACEMENT {
                length: size_of::<WINDOWPLACEMENT>() as u32,
                ..Default::default()
            };
            let _ = GetWindowPlacement(hwnd, &mut placement);
            let maximized = placement.showCmd == SW_SHOWMAXIMIZED.0 as u32
                || (placement.flags.0 & WPF_RESTORETOMAXIMIZED.0) != 0;
            placement.showCmd = if maximized {
                SW_SHOWMAXIMIZED.0 as u32
            } else {
                SW_SHOWNORMAL.0 as u32
            };
            placement.flags = WINDOWPLACEMENT_FLAGS(0);
            let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            {
                let mut slot = match HIDDEN_WINDOW.lock() {
                    Ok(slot) => slot,
                    Err(_) => return,
                };
                if slot.is_some() {
                    // Already hidden: keep the first saved placement.
                    return;
                }
                *slot = Some(HiddenWindow {
                    hwnd: hwnd.0 as isize,
                    ex_style,
                    placement,
                });
            }
            let tool_style =
                (ex_style | WS_EX_TOOLWINDOW.0 as isize) & !(WS_EX_APPWINDOW.0 as isize);
            let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, tool_style);
            let _ = SetWindowPos(
                hwnd,
                None,
                0,
                0,
                0,
                0,
                SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
            // Hiding also lets Windows pass activation on to the next window.
            let _ = ShowWindow(hwnd, SW_HIDE);
            // Show it again off-screen and without focus. SetWindowPlacement
            // also ends a minimized or maximized state, so the window does not
            // flash on screen; the saved placement brings that state back.
            let width = placement.rcNormalPosition.right - placement.rcNormalPosition.left;
            let height = placement.rcNormalPosition.bottom - placement.rcNormalPosition.top;
            let mut target = placement;
            target.showCmd = SW_SHOWNOACTIVATE.0 as u32;
            target.rcNormalPosition = RECT {
                left: OFFSCREEN,
                top: OFFSCREEN,
                right: OFFSCREEN + width,
                bottom: OFFSCREEN + height,
            };
            let _ = SetWindowPlacement(hwnd, &target);
        }
    }

    /// Put the window back on screen after `hide_main_window`.
    pub fn show_main_window() {
        let state = match HIDDEN_WINDOW.lock() {
            Ok(mut slot) => slot.take(),
            Err(_) => None,
        };
        let Some(state) = state else {
            return;
        };
        // SAFETY: `state` was saved from the live main window by
        // hide_main_window on this UI thread; IsWindow guards a closed window and
        // all values come from that saved state.
        unsafe {
            let hwnd = HWND(state.hwnd as *mut c_void);
            if !IsWindow(hwnd).as_bool() {
                return;
            }
            let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, state.ex_style);
            let _ = SetWindowPos(
                hwnd,
                None,
                0,
                0,
                0,
                0,
                SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
            let _ = SetWindowPlacement(hwnd, &state.placement);
            let _ = SetForegroundWindow(hwnd);
        }
    }

    pub fn claim_single_instance() -> bool {
        let name = wide(INSTANCE_MUTEX);
        // SAFETY: CreateMutexW gets a NUL-terminated name and returns an owned
        // handle; the handle is closed when another instance owns the mutex,
        // otherwise kept open for the process lifetime.
        unsafe {
            match CreateMutexW(None, BOOL(0), PCWSTR(name.as_ptr())) {
                Ok(handle) => {
                    if GetLastError() == ERROR_ALREADY_EXISTS {
                        let _ = CloseHandle(handle);
                        false
                    } else {
                        // Keep the handle open for the life of the process.
                        true
                    }
                }
                Err(_) => true,
            }
        }
    }

    // SAFETY: passes a NUL-terminated class name and a null window name to
    // FindWindowW; callers check the returned HWND before use.
    unsafe fn find_tray_window() -> Option<HWND> {
        let class_name = wide("SharkordTrayWindow");
        FindWindowW(PCWSTR(class_name.as_ptr()), PCWSTR(std::ptr::null())).ok()
    }

    // SAFETY: passes a null class name and a NUL-terminated window title to
    // FindWindowW; callers check the returned HWND where needed.
    unsafe fn find_main_window() -> Option<HWND> {
        let title = wide("Sharkord");
        FindWindowW(PCWSTR(std::ptr::null()), PCWSTR(title.as_ptr())).ok()
    }

    pub fn wake_existing_instance() -> bool {
        // SAFETY: handles come from FindWindowW and are only passed to
        // ShowWindow, SetForegroundWindow and PostMessageW; failures return false.
        unsafe {
            if let Some(hwnd) = find_tray_window() {
                return PostMessageW(hwnd, WM_TRAY_SHOW, WPARAM(0), LPARAM(0)).is_ok();
            }
            if let Some(hwnd) = find_main_window() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
                let _ = SetForegroundWindow(hwnd);
                return true;
            }
            false
        }
    }

    pub fn quit_existing_instance(timeout_ms: u32) -> bool {
        // SAFETY: posts to live windows found by FindWindowW, then opens, waits
        // on and closes the named mutex handle; all handles are released.
        unsafe {
            let sent = if let Some(hwnd) = find_tray_window() {
                PostMessageW(hwnd, WM_TRAY_QUIT, WPARAM(0), LPARAM(0)).is_ok()
            } else if let Some(hwnd) = find_main_window() {
                PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0)).is_ok()
            } else {
                false
            };
            if !sent {
                return false;
            }
            let name = wide(INSTANCE_MUTEX);
            if let Ok(mutex) =
                OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, BOOL(0), PCWSTR(name.as_ptr()))
            {
                let _ = WaitForSingleObject(mutex, timeout_ms);
                let _ = CloseHandle(mutex);
            }
            true
        }
    }

    pub fn set_autostart(enabled: bool) -> Result<(), String> {
        let subkey = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
        let value_name = wide("Sharkord");
        let mut key = HKEY::default();
        // SAFETY: registry subkey and value name are NUL-terminated UTF-16
        // buffers that outlive the calls; handles are closed on every path after
        // opening or creating, and the value bytes are UTF-16 for REG_SZ.
        unsafe {
            if enabled {
                let exe = std::env::current_exe()
                    .map_err(|e| format!("kunne ikke finde programfilen: {e}"))?;
                let command = format!("\"{}\" --tray", exe.to_string_lossy());
                let wide_command = wide(&command);
                let mut bytes = Vec::with_capacity(wide_command.len() * 2);
                for unit in &wide_command {
                    bytes.extend_from_slice(&unit.to_le_bytes());
                }
                let err = RegCreateKeyW(
                    HKEY_CURRENT_USER,
                    PCWSTR(subkey.as_ptr()),
                    &mut key,
                );
                if err.0 != 0 {
                    return Err(format!("kunne ikke åbne Windows' opstartsliste (fejl {})", err.0));
                }
                let err = RegSetValueExW(
                    key,
                    PCWSTR(value_name.as_ptr()),
                    0,
                    REG_SZ,
                    Some(&bytes),
                );
                let _ = RegCloseKey(key);
                if err.0 != 0 {
                    return Err(format!("kunne ikke skrive Windows' opstartsliste (fejl {})", err.0));
                }
                Ok(())
            } else {
                let err = RegOpenKeyExW(
                    HKEY_CURRENT_USER,
                    PCWSTR(subkey.as_ptr()),
                    0,
                    KEY_SET_VALUE,
                    &mut key,
                );
                if err.0 == ERROR_FILE_NOT_FOUND.0 {
                    return Ok(());
                }
                if err.0 != 0 {
                    return Err(format!("kunne ikke åbne Windows' opstartsliste (fejl {})", err.0));
                }
                let err = RegDeleteValueW(key, PCWSTR(value_name.as_ptr()));
                let _ = RegCloseKey(key);
                if err.0 != 0 && err.0 != ERROR_FILE_NOT_FOUND.0 {
                    return Err(format!("kunne ikke fjerne fra Windows' opstartsliste (fejl {})", err.0));
                }
                Ok(())
            }
        }
    }
}

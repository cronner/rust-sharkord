//! Native Windows file picker for chat attachments (`IFileOpenDialog`).

use std::path::PathBuf;

use windows::core::{HRESULT, IUnknown, PCWSTR};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Shell::{
    FileOpenDialog, IFileOpenDialog, IShellItemArray, FOS_ALLOWMULTISELECT, FOS_FILEMUSTEXIST,
    FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindow, GetWindowThreadProcessId, IsWindowVisible, GW_OWNER,
};

/// Show the Windows "Open" dialog and return the selected file paths.
/// Returns an empty list when the user cancels, and an error message when the
/// dialog itself cannot open.
pub fn pick_files(title: &str) -> Result<Vec<PathBuf>, String> {
    // SAFETY: COM is initialized on this thread for the duration of the dialog
    // call and CoUninitialize runs when this call initialized it; the returned
    // paths are owned Rust data.
    unsafe {
        let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        // S_OK and S_FALSE (already initialized) both need CoUninitialize;
        // RPC_E_CHANGED_MODE means another apartment mode is active and must
        // be left alone.
        let initialized = init.is_ok();
        let paths = pick_files_inner(title);
        if initialized {
            CoUninitialize();
        }
        paths
    }
}

// SAFETY: the caller must be on a thread with COM initialized (see
// `pick_files`); the dialog is created, shown and released on that thread.
unsafe fn pick_files_inner(title: &str) -> Result<Vec<PathBuf>, String> {
    let dialog =
        CoCreateInstance::<_, IFileOpenDialog>(&FileOpenDialog, None::<&IUnknown>, CLSCTX_ALL)
            .map_err(|e| format!("{e}"))?;
    if let Ok(options) = dialog.GetOptions() {
        let _ = dialog.SetOptions(
            options
                | FOS_ALLOWMULTISELECT
                | FOS_FILEMUSTEXIST
                | FOS_FORCEFILESYSTEM
                | FOS_NOCHANGEDIR,
        );
    }
    let title_wide: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    let _ = dialog.SetTitle(PCWSTR(title_wide.as_ptr()));
    if let Err(e) = dialog.Show(owner_window()) {
        // The user pressed Cancel: HRESULT_FROM_WIN32(ERROR_CANCELLED).
        if e.code() == HRESULT(0x8007_04C7u32 as i32) {
            return Ok(Vec::new());
        }
        return Err(format!("{e}"));
    }
    match dialog.GetResults() {
        Ok(items) => Ok(paths_from_items(&items)),
        Err(e) => Err(format!("{e}")),
    }
}

/// The app's own top-level window. The dialog must never be owned by another
/// app's window (for example when Sharkord is not in front), because Windows
/// disables the owner while the dialog is open.
// SAFETY: must run on a thread with COM initialized; passes a pointer to a
// live local through EnumWindows, which calls the callback synchronously.
unsafe fn owner_window() -> HWND {
    let mut found: Option<HWND> = None;
    let _ = EnumWindows(
        Some(find_owner),
        LPARAM(&mut found as *mut Option<HWND> as isize),
    );
    found.unwrap_or_default()
}

// SAFETY: EnumWindows passes the LPARAM from `owner_window`, a valid
// pointer to an Option<HWND> that lives for the whole enumeration.
unsafe extern "system" fn find_owner(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let found = &mut *(lparam.0 as *mut Option<HWND>);
    if found.is_some() || !IsWindowVisible(hwnd).as_bool() {
        return BOOL(1);
    }
    // Owned windows are dialogs and tool windows, not the main window.
    if GetWindow(hwnd, GW_OWNER).is_ok() {
        return BOOL(1);
    }
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if pid == GetCurrentProcessId() {
        *found = Some(hwnd);
    }
    BOOL(1)
}

// SAFETY: every display name comes from GetDisplayName, which allocates it
// with CoTaskMemAlloc; it is copied into a PathBuf and freed once with
// CoTaskMemFree.
unsafe fn paths_from_items(items: &IShellItemArray) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let count = items.GetCount().unwrap_or(0);
    for index in 0..count {
        let Ok(item) = items.GetItemAt(index) else {
            continue;
        };
        let Ok(name) = item.GetDisplayName(SIGDN_FILESYSPATH) else {
            continue;
        };
        if let Ok(text) = name.to_string() {
            out.push(PathBuf::from(text));
        }
        CoTaskMemFree(Some(name.0 as *const core::ffi::c_void));
    }
    out
}

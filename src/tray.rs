//! The tray icon, its menu, and starting with Windows.

use std::{env, ffi::c_void};

use windows::{
    Win32::{
        Foundation::*,
        System::{LibraryLoader::GetModuleHandleW, Registry::*},
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::{HSTRING, PCWSTR, Result, w},
};

const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const NAME: PCWSTR = w!("BetterTab");

/// `winresource` stores the first icon under id 1.
const ICON_ID: PCWSTR = PCWSTR(1 as _);

#[derive(Clone, Copy)]
pub enum Command {
    TogglePause = 1,
    ToggleAutostart,
    EditSettings,
    Quit,
}

fn data(hwnd: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        ..Default::default()
    }
}

pub fn add(hwnd: HWND, message: u32) {
    let mut data = data(hwnd);
    data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    data.uCallbackMessage = message;
    for (to, from) in data.szTip.iter_mut().zip("BetterTab".encode_utf16()) {
        *to = from;
    }
    unsafe {
        let module = GetModuleHandleW(None).unwrap_or_default();
        data.hIcon = LoadIconW(Some(module.into()), ICON_ID).unwrap_or_default();
        // Fails while Explorer is still starting, which announces itself when it is ready.
        let _ = Shell_NotifyIconW(NIM_ADD, &data);
    }
}

pub fn remove(hwnd: HWND) {
    let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &data(hwnd)) };
}

pub fn menu(hwnd: HWND, paused: bool) -> Option<Command> {
    let ticked = |on: bool| if on { MF_CHECKED } else { MF_UNCHECKED };
    unsafe {
        let menu = CreatePopupMenu().ok()?;
        for (flags, command, text) in [
            (ticked(paused), Command::TogglePause, w!("Pause")),
            (ticked(starts_with_windows()), Command::ToggleAutostart, w!("Start with Windows")),
            (MF_STRING, Command::EditSettings, w!("Edit settings")),
            (MF_STRING, Command::Quit, w!("Quit BetterTab")),
        ] {
            let _ = AppendMenuW(menu, flags, command as usize, text);
        }
        let mut at = POINT::default();
        let _ = GetCursorPos(&mut at);
        // Without focus the menu would stay open when the user clicks elsewhere.
        let _ = SetForegroundWindow(hwnd);
        let chosen = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY, at.x, at.y, None, hwnd, None);
        let _ = DestroyMenu(menu);
        [Command::TogglePause, Command::ToggleAutostart, Command::EditSettings, Command::Quit]
            .into_iter()
            .find(|&command| command as i32 == chosen.0)
    }
}

fn starts_with_windows() -> bool {
    unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, NAME, RRF_RT_REG_SZ, None, None, None).is_ok() }
}

pub fn toggle_autostart() -> Result<()> {
    unsafe {
        if starts_with_windows() {
            return RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, NAME).ok();
        }
        let command = HSTRING::from(format!("\"{}\"", env::current_exe()?.display()));
        let bytes = (command.len() + 1) * size_of::<u16>();
        let value = Some(command.as_ptr().cast::<c_void>());
        RegSetKeyValueW(HKEY_CURRENT_USER, RUN_KEY, NAME, REG_SZ.0, value, bytes as u32).ok()
    }
}

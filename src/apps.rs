//! Finds the windows Alt+Tab should offer and groups them by app.

use std::{cell::RefCell, collections::HashMap, ffi::c_void, rc::Rc};

use windows::{
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        Storage::{EnhancedStorage::*, Packaging::Appx::*},
        System::{Com::*, Threading::*},
        UI::{
            Shell::{PropertiesSystem::*, *},
            WindowsAndMessaging::*,
        },
    },
    core::{BOOL, HSTRING, PWSTR, Result},
};

use crate::{
    session::{App, Window},
    settings::Settings,
    view::premultiply,
};

const MAX_ICON_SIZES: usize = 4;

/// Premultiplied BGRA pixels, `size` by `size`.
#[derive(Default)]
pub struct Icon {
    pub size: i32,
    pub pixels: Vec<u32>,
}

#[derive(Default)]
pub struct AppInfo {
    /// Lowercase .exe name, or the package id for Store apps.
    key: String,
    name: String,
    /// What the shell calls this app. Empty when Windows would not say which program it is.
    shell_path: HSTRING,
    /// One per size in use, newest last. Monitors with different scaling need different sizes.
    icons: RefCell<Vec<Rc<Icon>>>,
}

impl AppInfo {
    fn new(key: String, shell_path: HSTRING, fallback_name: String) -> Self {
        let name = match key.as_str() {
            // Its file calls itself "Windows Explorer", which is not what anyone sees in Windows.
            "explorer.exe" => "File Explorer".to_owned(),
            _ => shell_name(&shell_path).unwrap_or(fallback_name),
        };
        Self { key, name, shell_path, icons: RefCell::default() }
    }

    /// Loads each size once, which takes Windows several milliseconds.
    pub fn icon(&self, size: i32) -> Rc<Icon> {
        if let Some(icon) = self.icons.borrow().iter().find(|icon| icon.size == size) {
            return icon.clone();
        }
        let pixels = load_icon(&self.shell_path, size).unwrap_or_default();
        let icon = Rc::new(Icon { size, pixels });
        let mut icons = self.icons.borrow_mut();
        if icons.len() == MAX_ICON_SIZES {
            icons.remove(0);
        }
        icons.push(icon.clone());
        icon
    }
}

fn shell_name(shell_path: &HSTRING) -> Option<String> {
    let text = |name: PWSTR| unsafe {
        let text = name.to_string().ok().map(|n| n.trim().to_owned()).filter(|n| !n.is_empty());
        CoTaskMemFree(Some(name.0 as *const c_void));
        text
    };
    unsafe {
        let item: IShellItem2 = SHCreateItemFromParsingName(shell_path, None).ok()?;
        if shell_path.to_string_lossy().starts_with("shell:") {
            text(item.GetDisplayName(SIGDN_NORMALDISPLAY).ok()?)
        } else {
            text(item.GetString(&PKEY_FileDescription).ok()?)
        }
    }
}

fn load_icon(shell_path: &HSTRING, size: i32) -> Result<Vec<u32>> {
    unsafe {
        let factory: IShellItemImageFactory = SHCreateItemFromParsingName(shell_path, None)?;
        let bitmap = factory.GetImage(SIZE { cx: size, cy: size }, SIIGBF_ICONONLY)?;
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size,
                biHeight: -size,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut pixels = vec![0u32; (size * size) as usize];
        let dc = CreateCompatibleDC(None);
        let target = Some(pixels.as_mut_ptr().cast());
        let rows = GetDIBits(dc, bitmap, 0, size as u32, target, &mut info, DIB_RGB_COLORS);
        let _ = DeleteDC(dc);
        let _ = DeleteObject(bitmap.into());
        if rows == 0 {
            return Err(windows::core::Error::from_thread());
        }
        // The shell returns some icons premultiplied and others not. A channel brighter than its
        // alpha can only be the second kind.
        let straight = |p: &u32| [0, 8, 16].iter().any(|shift| p >> shift & 0xFF > p >> 24);
        if pixels.iter().any(straight) {
            pixels.iter_mut().for_each(|p| *p = premultiply(*p, *p >> 24));
        }
        Ok(pixels)
    }
}

struct OwnedProcess(HANDLE);

impl OwnedProcess {
    fn of(hwnd: HWND) -> Option<Self> {
        let mut pid = 0;
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok().map(Self)
        }
    }

    fn path(&self) -> Option<String> {
        let mut buffer = [0u16; 1024];
        let mut len = buffer.len() as u32;
        let target = PWSTR(buffer.as_mut_ptr());
        unsafe { QueryFullProcessImageNameW(self.0, PROCESS_NAME_WIN32, target, &mut len).ok()? };
        Some(String::from_utf16_lossy(&buffer[..len as usize]))
    }

    fn package_app_id(&self) -> Option<String> {
        let mut buffer = [0u16; 256];
        let mut len = buffer.len() as u32;
        let target = Some(PWSTR(buffer.as_mut_ptr()));
        let found = unsafe { GetApplicationUserModelId(self.0, &mut len, target) } == ERROR_SUCCESS;
        (found && len > 1).then(|| String::from_utf16_lossy(&buffer[..len as usize - 1]))
    }
}

impl Drop for OwnedProcess {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

fn window_app_id(hwnd: HWND) -> Option<String> {
    unsafe {
        let store: IPropertyStore = SHGetPropertyStoreForWindow(hwnd).ok()?;
        let id = store.GetValue(&PKEY_AppUserModel_ID).ok()?.to_string();
        (!id.is_empty()).then_some(id)
    }
}

/// The key windows are grouped by, and the shell path to ask about name and icon.
fn identify(hwnd: HWND) -> (String, String) {
    let packaged = |id: String| (id.to_lowercase(), format!("shell:AppsFolder\\{id}"));
    let process = OwnedProcess::of(hwnd);
    if let Some(id) = process.as_ref().and_then(OwnedProcess::package_app_id) {
        return packaged(id);
    }
    let path = process.and_then(|p| p.path()).unwrap_or_default();
    let exe = path.rsplit('\\').next().unwrap_or_default().to_lowercase();
    // Store apps such as Settings draw inside a window that belongs to this shared host.
    if exe == "applicationframehost.exe"
        && let Some(id) = window_app_id(hwnd)
    {
        return packaged(id);
    }
    if exe.is_empty() { (class_name(hwnd).to_lowercase(), String::new()) } else { (exe, path) }
}

fn class_name(hwnd: HWND) -> String {
    let mut buffer = [0u16; 256];
    let len = unsafe { GetClassNameW(hwnd, &mut buffer) };
    String::from_utf16_lossy(&buffer[..len as usize])
}

/// Reads the title Windows has stored, which cannot block on a frozen app.
fn title(hwnd: HWND) -> String {
    let mut buffer = [0u16; 512];
    let len = unsafe { GetWindowTextW(hwnd, &mut buffer) };
    String::from_utf16_lossy(&buffer[..len as usize])
}

/// The rules Windows itself uses to decide what appears in Alt+Tab.
fn is_switchable(hwnd: HWND) -> bool {
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            return false;
        }
        let style = WINDOW_EX_STYLE(GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32);
        if !style.contains(WS_EX_APPWINDOW) {
            if style.contains(WS_EX_TOOLWINDOW) || style.contains(WS_EX_NOACTIVATE) {
                return false;
            }
            // A dialog stands in for its owner, so one app does not appear twice.
            let mut candidate = GetAncestor(hwnd, GA_ROOTOWNER);
            loop {
                let popup = GetLastActivePopup(candidate);
                if popup == candidate || IsWindowVisible(popup).as_bool() {
                    candidate = popup;
                    break;
                }
                candidate = popup;
            }
            if candidate != hwnd {
                return false;
            }
        }
        // Windows on another virtual desktop, and suspended Store apps, are cloaked.
        let mut cloaked = 0u32;
        let out = (&raw mut cloaked).cast();
        let _ = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, out, size_of::<u32>() as u32);
        cloaked == 0
    }
}

/// Every window on offer, topmost first.
pub fn switchable_windows() -> Vec<HWND> {
    unsafe extern "system" fn collect(hwnd: HWND, found: LPARAM) -> BOOL {
        let found = unsafe { &mut *(found.0 as *mut Vec<HWND>) };
        if is_switchable(hwnd) && !title(hwnd).is_empty() {
            found.push(hwnd);
        }
        true.into()
    }
    let mut found: Vec<HWND> = Vec::new();
    let _ = unsafe { EnumWindows(Some(collect), LPARAM(&raw mut found as isize)) };
    found
}

/// Puts the windows used last in front. Ones missing from `recent` go last, in the order given.
pub fn newest_first(windows: &mut [HWND], recent: &[isize]) {
    let rank = |w: &HWND| recent.iter().position(|&hwnd| hwnd == w.0 as isize);
    windows.sort_by_key(|w| rank(w).unwrap_or(usize::MAX));
}

#[derive(Default)]
pub struct AppCache(HashMap<String, Rc<AppInfo>>);

impl AppCache {
    fn info(&mut self, hwnd: HWND) -> Rc<AppInfo> {
        let (key, path) = identify(hwnd);
        self.0
            .entry(key)
            .or_insert_with_key(|key| {
                let fallback = key.strip_suffix(".exe").unwrap_or(key).to_owned();
                Rc::new(AppInfo::new(key.clone(), path.into(), fallback))
            })
            .clone()
    }

    /// Groups windows into apps. Both keep the order of `windows`, which is newest first.
    pub fn group(&mut self, windows: &[HWND], settings: &Settings) -> Vec<App> {
        let mut apps: Vec<App> = Vec::new();
        for &hwnd in windows {
            let info = self.info(hwnd);
            let Some(name) = settings.display_name(&info.key, &info.name) else { continue };
            let window = Window { hwnd: hwnd.0 as isize, title: short_title(&title(hwnd), &name) };
            match apps.iter_mut().find(|app| app.info.key == info.key) {
                Some(app) => app.windows.push(window),
                None => apps.push(App { info, name, windows: vec![window], recent: 0 }),
            }
        }
        apps
    }
}

/// Cuts what the icon already says, or what nobody reads: "Helios [D:\a\Helios.blend] - Blender
/// 4.2" becomes "Helios", and a bare path becomes its file name.
fn short_title(title: &str, app: &str) -> String {
    let app = app.to_lowercase();
    let mut short = title.trim();
    for separator in [" - ", " \u{2013} ", " \u{2014} ", " | "] {
        if let Some((rest, last)) = short.rsplit_once(separator) {
            let last = last.trim().to_lowercase();
            if !last.is_empty()
                && !rest.trim().is_empty()
                && (last.contains(&app) || app.contains(&last))
            {
                short = rest.trim();
                break;
            }
        }
    }
    if let Some((rest, path)) = short.split_once(" [")
        && path.get(1..3) == Some(":\\")
    {
        short = rest;
    }
    if short.get(1..3) == Some(":\\") {
        short = short.trim_end_matches('\\').rsplit('\\').next().unwrap_or(short);
    }
    short.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_used_last_come_first() {
        let order = |recent: &[isize]| {
            let mut windows = [1, 2, 3, 4].map(|n: isize| HWND(n as _));
            newest_first(&mut windows, recent);
            windows.map(|w| w.0 as isize)
        };
        assert_eq!(order(&[3, 99, 1]), [3, 1, 2, 4]);
        assert_eq!(order(&[1, 3]), [1, 3, 2, 4]);
        assert_eq!(order(&[]), [1, 2, 3, 4]);
    }

    #[test]
    fn titles_lose_the_app_name_and_paths() {
        for (title, app, short) in [
            ("Muse - Brave", "Brave Browser", "Muse"),
            ("#general | Outlaws MC - Discord", "Discord", "#general | Outlaws MC"),
            ("Helios [D:\\a\\Helios.blend] - Blender 4.2", "Blender", "Helios"),
            ("C:\\Program Files\\Blender\\blender.exe", "Terminal", "blender.exe"),
            ("D:\\", "Terminal", "D:"),
            ("MGMT - Time to Pretend", "Spotify", "MGMT - Time to Pretend"),
            ("Notes [draft]", "Editor", "Notes [draft]"),
            ("Discord", "Discord", "Discord"),
            ("\u{e9}t\u{e9} [\u{e9}\u{e9}\u{e9}]", "Editor", "\u{e9}t\u{e9} [\u{e9}\u{e9}\u{e9}]"),
        ] {
            assert_eq!(short_title(title, app), short, "{title}");
        }
    }
}

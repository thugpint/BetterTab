#![windows_subsystem = "windows"]

mod apps;
mod session;
mod settings;
mod tray;
mod view;

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::atomic::{AtomicBool, AtomicIsize, Ordering::Relaxed},
    thread,
};

use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::{Com::*, LibraryLoader::GetModuleHandleW, Threading::CreateMutexW},
        UI::{
            Accessibility::*, HiDpi::*, Input::KeyboardAndMouse::*, Shell::ShellExecuteW,
            WindowsAndMessaging::*,
        },
    },
    core::{HSTRING, Result, w},
};

use apps::{AppCache, AppInfo, newest_first, switchable_windows};
use session::{Move, Session};
use settings::Settings;
use tray::Command;
use view::{Drawn, Hit, Layout};

/// Tab was pressed with Alt down. `wparam` is 1 when Shift was down too.
const WM_TAB: u32 = WM_APP;
const WM_CANCEL: u32 = WM_APP + 1;
const WM_TRAY: u32 = WM_APP + 2;

/// Runs only while the switcher is open.
const TIMER: usize = 1;
/// The first tick draws the panel, so a quick tap switches without ever drawing it.
const TICK_MS: u32 = 70;
/// How far the mouse has to move before it takes over the highlight.
const MOUSE_WAKE_PX: i32 = 6;
/// The key above Tab, whatever the keyboard layout prints on it.
const SCAN_ABOVE_TAB: isize = 0x29;

// Shared with the keyboard hook, which runs on its own thread so that slow work here can never
// delay typing or a game.
static OVERLAY: AtomicIsize = AtomicIsize::new(0);
static OPEN: AtomicBool = AtomicBool::new(false);
static PAUSED: AtomicBool = AtomicBool::new(false);
static TAB_TAKEN: AtomicBool = AtomicBool::new(false);
static ESC_TAKEN: AtomicBool = AtomicBool::new(false);

struct Open {
    session: Session,
    /// `None` until the panel is on screen.
    drawn: Option<Drawn>,
    /// The window that had focus before the switcher took it.
    came_from: HWND,
    /// Where the panel is. Kept because `came_from` may be closed from the panel.
    monitor: HMONITOR,
    /// Where the mouse was when a key last moved the highlight, until it moves far enough to count.
    /// Windows reports a move when the panel is redrawn under a still mouse.
    mouse_at_rest: Option<POINT>,
    /// What the mouse button went down on. A click counts only if it is let go there too.
    pressed: Option<Hit>,
}

// Windows can call `window_proc` again from inside many API calls. No borrow of these is ever held
// across one that does: focus, show, close, menu and shell calls work on values taken out first.
thread_local! {
    static SWITCHER: RefCell<Option<Open>> = const { RefCell::new(None) };
    static CACHE: RefCell<AppCache> = RefCell::default();
    /// Window handles, most recently focused first.
    static RECENT: RefCell<Vec<isize>> = const { RefCell::new(Vec::new()) };
    static TASKBAR_CREATED: Cell<u32> = const { Cell::new(0) };
}

fn main() -> Result<()> {
    unsafe {
        let _single_instance = CreateMutexW(None, false, w!("Local\\BetterTab"))?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return Ok(());
        }
        // Refused when the user set a compatibility override on the .exe, which then applies.
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;

        let class = WNDCLASSW {
            // The second click of a double-click then arrives as its own message, which nothing
            // handles. Closing moves the next X under the mouse, and it must not close that too.
            style: CS_DBLCLKS,
            lpfnWndProc: Some(window_proc),
            hInstance: GetModuleHandleW(None)?.into(),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: w!("BetterTab"),
            ..Default::default()
        };
        RegisterClassW(&class);
        let style = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED;
        let name = class.lpszClassName;
        let hwnd = CreateWindowExW(
            style,
            name,
            name,
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(class.hInstance),
            None,
        )?;
        view::clear(hwnd)?;
        OVERLAY.store(hwnd.0 as isize, Relaxed);

        RECENT.set(switchable_windows().iter().map(|w| w.0 as isize).collect());
        let (event, flags) = (EVENT_SYSTEM_FOREGROUND, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS);
        SetWinEventHook(event, event, None, Some(on_focus_change), 0, 0, flags);
        thread::Builder::new().stack_size(64 * 1024).spawn(keyboard_thread)?;

        TASKBAR_CREATED.set(RegisterWindowMessageW(w!("TaskbarCreated")));
        tray::add(hwnd, WM_TRAY);
        warm_up();

        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            DispatchMessageW(&message);
        }
        tray::remove(hwnd);
    }
    Ok(())
}

fn keyboard_thread() {
    unsafe {
        if SetWindowsHookExW(WH_KEYBOARD_LL, Some(on_key), None, 0).is_err() {
            std::process::exit(1);
        }
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).as_bool() {}
    }
}

/// Sees every key press, so it does as little as possible: it takes Alt+Tab, and Esc while the
/// switcher is open, and passes everything else on untouched. It stores no keys.
unsafe extern "system" fn on_key(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let key = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let pressed = matches!(wparam.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
        let taken = match VIRTUAL_KEY(key.vkCode as u16) {
            VK_TAB => take_tab(pressed, key.flags.contains(LLKHF_ALTDOWN)),
            VK_ESCAPE => take_key(VK_ESCAPE, &ESC_TAKEN, pressed, OPEN.load(Relaxed), || {
                post(WM_CANCEL, 0);
            }),
            _ => false,
        };
        if taken {
            return LRESULT(1);
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

fn take_tab(pressed: bool, alt: bool) -> bool {
    // Ctrl+Alt+Tab and Win+Alt+Tab keep their Windows meaning.
    let ours = alt && !PAUSED.load(Relaxed) && ![VK_CONTROL, VK_LWIN, VK_RWIN].into_iter().any(is_down);
    let first = !TAB_TAKEN.load(Relaxed);
    take_key(VK_TAB, &TAB_TAKEN, pressed, ours, || {
        if first {
            // The app in front would otherwise see Alt pressed and released alone, and open its
            // menu bar. This key code is unassigned and does nothing.
            let tap = |flags| INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT { wVk: VIRTUAL_KEY(0xE8), dwFlags: flags, ..Default::default() },
                },
            };
            let taps = [tap(KEYBD_EVENT_FLAGS(0)), tap(KEYEVENTF_KEYUP)];
            unsafe { SendInput(&taps, size_of::<INPUT>() as i32) };
        }
        post(WM_TAB, is_down(VK_SHIFT) as usize);
    })
}

/// Decides whether to keep a key from other programs. They must get a release exactly when they
/// got the press, or the key would stay stuck down for them. `taken` remembers which it was.
fn take_key(
    key: VIRTUAL_KEY,
    taken: &AtomicBool,
    pressed: bool,
    ours: bool,
    act: impl FnOnce(),
) -> bool {
    if !pressed {
        return taken.swap(false, Relaxed);
    }
    if ours {
        act();
        // Already down means another program got this press, before Alt was held.
        if !is_down(key) {
            taken.store(true, Relaxed);
        }
        return true;
    }
    // A repeat of a press that was ours.
    taken.load(Relaxed)
}

fn is_down(key: VIRTUAL_KEY) -> bool {
    unsafe { GetAsyncKeyState(key.0 as i32) < 0 }
}

fn post(message: u32, wparam: usize) {
    let overlay = HWND(OVERLAY.load(Relaxed) as _);
    let _ = unsafe { PostMessageW(Some(overlay), message, WPARAM(wparam), LPARAM(0)) };
}

unsafe extern "system" fn on_focus_change(
    _: HWINEVENTHOOK,
    _: u32,
    hwnd: HWND,
    _: i32,
    _: i32,
    _: u32,
    _: u32,
) {
    note_focus(hwnd);
}

fn note_focus(hwnd: HWND) {
    RECENT.with_borrow_mut(|recent| {
        let hwnd = hwnd.0 as isize;
        recent.retain(|&other| other != hwnd);
        recent.insert(0, hwnd);
        // Closed windows sink to the end and drop off here.
        recent.truncate(128);
    });
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let mouse = || POINT { x: lparam.0 as i16 as i32, y: (lparam.0 >> 16) as i16 as i32 };
    match msg {
        WM_TAB => on_tab(hwnd, wparam.0 == 1),
        WM_CANCEL => cancel(hwnd),
        WM_TIMER => on_tick(hwnd),
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let (scan, repeat) = (lparam.0 >> 16 & 0xFF, lparam.0 >> 30 & 1 == 1);
            on_overlay_key(hwnd, VIRTUAL_KEY(wparam.0 as u16), scan, repeat);
        }
        WM_KEYUP | WM_SYSKEYUP if wparam.0 == VK_MENU.0 as usize => commit(hwnd),
        WM_KEYUP | WM_SYSKEYUP | WM_SYSCHAR => {}
        // Something else took focus, such as a click outside the panel.
        WM_KILLFOCUS => drop(close(hwnd)),
        WM_MOUSEMOVE => on_mouse_move(hwnd, mouse()),
        WM_LBUTTONDOWN => on_press(hwnd, mouse()),
        WM_LBUTTONUP => on_release(hwnd, mouse()),
        WM_TRAY if matches!(lparam.0 as u32, WM_LBUTTONUP | WM_RBUTTONUP) => on_tray_click(hwnd),
        _ if msg == TASKBAR_CREATED.get() => tray::add(hwnd, WM_TRAY),
        _ => return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
    LRESULT(0)
}

fn on_tick(hwnd: HWND) {
    // Normally the key up arrives as a message. It goes elsewhere if the overlay could not get
    // focus, or the screen was locked, and the switcher must not stay open then.
    if !is_down(VK_MENU) {
        commit(hwnd);
    } else if SWITCHER.with_borrow(|s| s.as_ref().is_some_and(is_stale)) {
        repaint(hwnd);
    }
}

/// Whether the panel is not drawn yet, or the mouse went on or off a close button since.
fn is_stale(open: &Open) -> bool {
    let now = |drawn: &Drawn| drawn.layout.hot(open.session.selected, mouse_position());
    open.drawn.as_ref().is_none_or(|drawn| drawn.hot != now(drawn))
}

fn mouse_position() -> POINT {
    let mut at = POINT::default();
    let _ = unsafe { GetCursorPos(&mut at) };
    at
}

fn on_tab(hwnd: HWND, back: bool) {
    if OPEN.load(Relaxed) {
        step(hwnd, if back { Move::PreviousApp } else { Move::NextApp });
    } else {
        open(hwnd, back);
        // A fast tap lets go of Alt before the overlay has focus, so its key up went elsewhere.
        if !is_down(VK_MENU) {
            commit(hwnd);
        }
    }
}

/// Reads what is open right now. `None` when there is nothing to switch to.
fn find_session(current: HWND) -> Option<Session> {
    let mut windows = switchable_windows();
    let settings = Settings::load();
    // Windows that never had focus since startup still deserve a place, after the others.
    let mut recent = RECENT.with_borrow(Clone::clone);
    recent.extend(windows.iter().map(|w| w.0 as isize));
    newest_first(&mut windows, &recent);
    let mut cache = CACHE.take();
    let apps = cache.group(&windows, &settings);
    CACHE.set(cache);
    Session::new(apps, &recent, current.0 as isize)
}

/// Loads names and icons for the open apps, so that the first Alt+Tab is as fast as the rest.
fn warm_up() {
    let current = unsafe { GetForegroundWindow() };
    if let Some(session) = find_session(current) {
        let size = layout_for(&session, monitor_of(current), 0).icon_size();
        session.apps.iter().for_each(|app| drop(app.info.icon(size)));
    }
}

fn open(hwnd: HWND, back: bool) {
    let came_from = unsafe { GetForegroundWindow() };
    let session = find_session(came_from);
    let Some(mut session) = session else { return };
    if back {
        session.step(Move::PreviousApp);
    }
    SWITCHER.set(Some(Open {
        session,
        drawn: None,
        came_from,
        monitor: monitor_of(came_from),
        mouse_at_rest: Some(mouse_position()),
        pressed: None,
    }));
    OPEN.store(true, Relaxed);
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNA);
        take_focus(hwnd);
        SetTimer(Some(hwnd), TIMER, TICK_MS, None);
    }
}

fn take_focus(hwnd: HWND) {
    unsafe {
        if !SetForegroundWindow(hwnd).as_bool() {
            // Windows only lets the process behind the latest input change focus, so send an empty
            // mouse event to become that process.
            SendInput(&[INPUT::default()], size_of::<INPUT>() as i32);
            let _ = SetForegroundWindow(hwnd);
        }
    }
}

/// Hides the overlay and hands back what it was showing.
fn close(hwnd: HWND) -> Option<Open> {
    let open = SWITCHER.take()?;
    OPEN.store(false, Relaxed);
    unsafe {
        let _ = KillTimer(Some(hwnd), TIMER);
        let _ = view::clear(hwnd);
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
    Some(open)
}

fn commit(hwnd: HWND) {
    if let Some(target) = SWITCHER.with_borrow(|s| s.as_ref().map(|open| open.session.window().hwnd)) {
        leave_to(hwnd, HWND(target as _));
    }
}

fn cancel(hwnd: HWND) {
    if let Some(target) = SWITCHER.with_borrow(|s| s.as_ref().map(|open| open.came_from)) {
        leave_to(hwnd, target);
    }
}

/// Gives focus to `target`, then hides. The other way round, Windows would pick a window itself.
fn leave_to(hwnd: HWND, target: HWND) {
    unsafe {
        if IsIconic(target).as_bool() {
            // Refused for a window running as administrator, which the older call can still reach.
            if !ShowWindowAsync(target, SW_RESTORE).as_bool() {
                SwitchToThisWindow(target, true);
            }
        }
    }
    take_focus(target);
    close(hwnd);
}

fn step(hwnd: HWND, by: Move) {
    update(hwnd, |open| {
        open.session.step(by);
        open.mouse_at_rest = Some(mouse_position());
    });
}

/// Changes what is open and, if the panel is already on screen, redraws it.
fn update(hwnd: HWND, change: impl FnOnce(&mut Open)) {
    let visible = SWITCHER.with_borrow_mut(|switcher| {
        let Some(open) = switcher else { return false };
        change(open);
        open.drawn.is_some() && !open.session.apps.is_empty()
    });
    if visible {
        repaint(hwnd);
    }
}

fn monitor_of(hwnd: HWND) -> HMONITOR {
    unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTOPRIMARY) }
}

fn layout_for(session: &Session, handle: HMONITOR, first_row: usize) -> Layout {
    let mut monitor = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    let (mut dpi, mut dpi_y) = (96, 96);
    unsafe {
        let _ = GetMonitorInfoW(handle, &mut monitor);
        let _ = GetDpiForMonitor(handle, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y);
    }
    let counts: Vec<usize> = session.apps.iter().map(|app| app.windows.len()).collect();
    Layout::new(&counts, session.selected, first_row, monitor.rcWork, dpi)
}

fn repaint(hwnd: HWND) {
    let planned = SWITCHER.with_borrow(|switcher| {
        let Open { session, drawn, monitor, .. } = switcher.as_ref()?;
        let first_row = drawn.as_ref().map_or(0, |old| old.layout.first_row(session.selected.app));
        let apps: Vec<Rc<AppInfo>> = session.apps.iter().map(|app| app.info.clone()).collect();
        Some((layout_for(session, *monitor, first_row), apps))
    });
    let Some((new, apps)) = planned else { return };
    apps.iter().for_each(|app| drop(app.icon(new.icon_size())));

    let spoken = SWITCHER.with_borrow_mut(|switcher| {
        let Open { session, drawn, .. } = switcher.as_mut()?;
        let hot = new.hot(session.selected, mouse_position());
        *drawn = Some(view::paint(hwnd, session, new, hot, drawn.take()).ok()?);
        Some(view::spoken(session))
    });
    if let Some(spoken) = spoken {
        unsafe {
            let _ = SetWindowTextW(hwnd, &spoken);
            NotifyWinEvent(EVENT_OBJECT_FOCUS, hwnd, OBJID_WINDOW.0, CHILDID_SELF as i32);
        }
    }
}

fn on_overlay_key(hwnd: HWND, key: VIRTUAL_KEY, scan: isize, repeat: bool) {
    match key {
        VK_RIGHT => step(hwnd, Move::NextApp),
        VK_LEFT => step(hwnd, Move::PreviousApp),
        VK_DOWN => step(hwnd, Move::NextWindow),
        VK_UP => step(hwnd, Move::PreviousWindow),
        // Holding the key must not close one window after another.
        VK_DELETE if !repeat => close_highlighted(hwnd, false),
        _ if scan == SCAN_ABOVE_TAB => {
            step(hwnd, if is_down(VK_SHIFT) { Move::PreviousWindow } else { Move::NextWindow });
        }
        _ => {}
    }
}

/// Asks the highlighted window, or every window of its app, to close.
fn close_highlighted(hwnd: HWND, whole_app: bool) {
    let targets = SWITCHER.with_borrow(|switcher| {
        let session = &switcher.as_ref()?.session;
        let app = &session.apps[session.selected.app];
        Some(if whole_app {
            app.windows.iter().map(|w| w.hwnd).collect()
        } else {
            vec![session.window().hwnd]
        })
    });
    let Some(mut closing) = targets else { return };
    // Refused for a window running as administrator, which then stays in the list.
    closing.retain(|&target| unsafe {
        let target = Some(HWND(target as _));
        PostMessageW(target, WM_CLOSE, WPARAM(0), LPARAM(0)).is_ok() || !IsWindow(target).as_bool()
    });
    let mut any_left = true;
    update(hwnd, |open| any_left = open.session.remove(&closing));
    if !any_left {
        close(hwnd);
    }
}

/// Moves the highlight to what the mouse is over.
fn highlight(session: &mut Session, hit: Hit) {
    match hit.window {
        Some(window) => session.selected.window = window,
        None if hit.app != session.selected.app => session.select_app(hit.app),
        None => {}
    }
}

fn on_mouse_move(hwnd: HWND, at: POINT) {
    let screen = mouse_position();
    let changed = SWITCHER.with_borrow_mut(|switcher| {
        let open = switcher.as_mut()?;
        if let Some(rest) = open.mouse_at_rest {
            if (screen.x - rest.x).abs().max((screen.y - rest.y).abs()) < MOUSE_WAKE_PX {
                return None;
            }
            open.mouse_at_rest = None;
        }
        let hit = open.drawn.as_ref()?.layout.hit(at.x, at.y)?;
        let before = open.session.selected;
        highlight(&mut open.session, hit);
        (open.session.selected != before || is_stale(open)).then_some(())
    });
    if changed.is_some() {
        repaint(hwnd);
    }
}

fn on_press(hwnd: HWND, at: POINT) {
    // The highlight may still be elsewhere if the mouse never moved, so point it at the click.
    update(hwnd, |open| {
        open.pressed = open.drawn.as_ref().and_then(|drawn| drawn.layout.hit(at.x, at.y));
        if let Some(hit) = open.pressed {
            highlight(&mut open.session, hit);
        }
    });
}

fn on_release(hwnd: HWND, at: POINT) {
    let clicked = SWITCHER.with_borrow_mut(|switcher| {
        let open = switcher.as_mut()?;
        let pressed = open.pressed.take()?;
        (open.drawn.as_ref()?.layout.hit(at.x, at.y) == Some(pressed)).then_some(pressed)
    });
    match clicked {
        Some(hit) if hit.close => close_highlighted(hwnd, hit.window.is_none()),
        Some(_) => commit(hwnd),
        None => {}
    }
}

fn on_tray_click(hwnd: HWND) {
    let Some(command) = tray::menu(hwnd, PAUSED.load(Relaxed)) else { return };
    match command {
        Command::TogglePause => {
            PAUSED.fetch_xor(true, Relaxed);
        }
        Command::ToggleAutostart => {
            if let Err(error) = tray::toggle_autostart() {
                complain(&format!("Could not change the startup setting.\n\n{error}"));
            }
        }
        Command::EditSettings => match Settings::file_to_edit() {
            Ok(path) => unsafe {
                ShellExecuteW(
                    None,
                    w!("open"),
                    &HSTRING::from(path.as_path()),
                    None,
                    None,
                    SW_SHOWNORMAL,
                );
            },
            Err(error) => complain(&format!("Could not create the settings file.\n\n{error}")),
        },
        Command::Quit => unsafe { PostQuitMessage(0) },
    }
}

fn complain(text: &str) {
    unsafe { MessageBoxW(None, &HSTRING::from(text), w!("BetterTab"), MB_ICONWARNING) };
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    fn time(name: &str, mut work: impl FnMut()) {
        let mut runs: Vec<_> = (0..100)
            .map(|_| {
                let start = Instant::now();
                work();
                start.elapsed()
            })
            .collect();
        runs.sort();
        println!("{name:<28} median {:>9.1?}  p95 {:>9.1?}", runs[50], runs[95]);
    }

    /// Times each part of a switch with the apps open right now, without showing anything.
    #[test]
    #[ignore = "a measurement, run with: cargo test --release timings -- --ignored --nocapture"]
    fn timings() {
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
            let style = WS_EX_TOOLWINDOW | WS_EX_LAYERED;
            let hwnd =
                CreateWindowExW(style, w!("STATIC"), None, WS_POPUP, 0, 0, 1, 1, None, None, None, None)
                    .unwrap();
            let current = GetForegroundWindow();
            let mut session = find_session(current).expect("needs an open window");
            // Whatever is open, one app has a list, so that both kinds of panel get measured.
            for n in 0..4 {
                let title = format!("A window with a fairly ordinary title {n}");
                session.apps[0].windows.push(session::Window { hwnd: n, title });
            }
            let counts: Vec<usize> = session.apps.iter().map(|app| app.windows.len()).collect();
            println!("windows per app {counts:?}");

            time("list windows", || drop(switchable_windows()));
            time("read settings", || drop(Settings::load()));
            time("whole session", || drop(find_session(current)));
            for (dpi, right, bottom) in [(96, 1920, 1032), (144, 3840, 2088)] {
                let area = RECT { left: 0, top: 0, right, bottom };
                for app in [counts.iter().position(|&n| n == 1), counts.iter().position(|&n| n > 1)] {
                    let Some(app) = app else { continue };
                    session.select_app(app);
                    let plan = || Layout::new(&counts, session.selected, 0, area, dpi);
                    session.apps.iter().for_each(|app| drop(app.info.icon(plan().icon_size())));
                    let kind = if counts[app] == 1 { "single" } else { "list" };
                    time(&format!("paint {dpi} dpi {kind}"), || {
                        drop(view::paint(hwnd, &session, plan(), None, None).unwrap());
                    });
                    // Between two icons with one window each, or two rows of the list.
                    let by = if counts[app] == 1 {
                        [Move::NextApp, Move::PreviousApp]
                    } else {
                        [Move::NextWindow, Move::PreviousWindow]
                    };
                    let mut drawn = None;
                    let mut turn = by.into_iter().cycle();
                    time(&format!("tab {dpi} dpi {kind}"), || {
                        session.step(turn.next().unwrap());
                        let layout = Layout::new(&counts, session.selected, 0, area, dpi);
                        drawn = Some(view::paint(hwnd, &session, layout, None, drawn.take()).unwrap());
                    });
                }
            }
            time("clear", || view::clear(hwnd).unwrap());
        }
    }
}

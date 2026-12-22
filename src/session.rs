//! What is on offer while the switcher is open, and which window is highlighted.

use std::rc::Rc;

use crate::apps::AppInfo;

pub struct Window {
    pub hwnd: isize,
    pub title: String,
}

/// One icon in the row. `windows` is never empty.
pub struct App {
    pub info: Rc<AppInfo>,
    pub name: String,
    pub windows: Vec<Window>,
    /// Where a jump to this app lands: the window used last, or highlighted last if it had one.
    pub recent: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    pub app: usize,
    pub window: usize,
}

#[derive(Clone, Copy, Debug)]
pub enum Move {
    NextApp,
    PreviousApp,
    NextWindow,
    PreviousWindow,
}

pub struct Session {
    pub apps: Vec<App>,
    pub selected: Selection,
}

impl Session {
    /// `recent` lists window handles, most recently used first. The highlight starts on the
    /// newest one that is not `current`, so a quick tap returns to the previous window.
    pub fn new(apps: Vec<App>, recent: &[isize], current: isize) -> Option<Self> {
        let find = |hwnd: isize| {
            apps.iter().enumerate().find_map(|(app, a)| {
                let window = a.windows.iter().position(|w| w.hwnd == hwnd)?;
                Some(Selection { app, window })
            })
        };
        let selected = recent
            .iter()
            .filter(|&&hwnd| hwnd != current)
            .find_map(|&hwnd| find(hwnd))
            .or_else(|| find(current))?;
        Some(Self { apps, selected })
    }

    pub fn window(&self) -> &Window {
        &self.apps[self.selected.app].windows[self.selected.window]
    }

    pub fn select_app(&mut self, app: usize) {
        let left = self.selected;
        self.apps[left.app].recent = left.window;
        self.selected = Selection { app, window: self.apps[app].recent };
    }

    pub fn step(&mut self, by: Move) {
        let Selection { app, window } = self.selected;
        let apps = self.apps.len();
        let windows = self.apps[app].windows.len();
        let (next_app, previous_app) = ((app + 1) % apps, (app + apps - 1) % apps);
        match by {
            // With no other app to go to, Tab still has to do something.
            Move::NextApp if apps == 1 => self.step(Move::NextWindow),
            Move::PreviousApp if apps == 1 => self.step(Move::PreviousWindow),
            Move::NextApp => self.select_app(next_app),
            Move::PreviousApp => self.select_app(previous_app),
            Move::NextWindow => self.selected.window = (window + 1) % windows,
            Move::PreviousWindow => self.selected.window = (window + windows - 1) % windows,
        }
    }

    /// Drops the `closed` windows of the highlighted app. Returns false when nothing is left to show.
    pub fn remove(&mut self, closed: &[isize]) -> bool {
        let Selection { app, window } = self.selected;
        let entry = &mut self.apps[app];
        let kept = |w: &Window| !closed.contains(&w.hwnd);
        let kept_before = |index: usize| entry.windows[..index].iter().filter(|w| kept(w)).count();
        let (window, recent) = (kept_before(window), kept_before(entry.recent));
        entry.windows.retain(kept);
        if entry.windows.is_empty() {
            self.apps.remove(app);
            if self.apps.is_empty() {
                return false;
            }
            let app = app.min(self.apps.len() - 1);
            self.selected = Selection { app, window: self.apps[app].recent };
        } else {
            let last = entry.windows.len() - 1;
            entry.recent = recent.min(last);
            self.selected.window = window.min(last);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Discord (1), Terminal (10, 11, 12; 11 used last), Spotify (20).
    fn session(recent: &[isize], current: isize) -> Session {
        let app = |hwnds: &[isize], recent| App {
            info: Rc::default(),
            name: String::new(),
            windows: hwnds.iter().map(|&hwnd| Window { hwnd, title: String::new() }).collect(),
            recent,
        };
        let apps = vec![app(&[1], 0), app(&[10, 11, 12], 1), app(&[20], 0)];
        Session::new(apps, recent, current).unwrap()
    }

    fn walk(session: &mut Session, by: Move, times: usize) -> Vec<isize> {
        (0..times)
            .map(|_| {
                session.step(by);
                session.window().hwnd
            })
            .collect()
    }

    #[test]
    fn opens_on_the_previous_window_even_inside_the_same_app() {
        assert_eq!(session(&[20, 1, 10], 20).window().hwnd, 1);
        assert_eq!(session(&[10, 12, 1], 10).window().hwnd, 12);
    }

    #[test]
    fn opens_on_the_newest_window_when_the_current_one_is_not_listed() {
        assert_eq!(session(&[99, 20, 1], 99).window().hwnd, 20);
    }

    #[test]
    fn opens_on_the_current_window_when_it_is_the_only_one() {
        assert_eq!(session(&[20], 20).window().hwnd, 20);
    }

    #[test]
    fn app_moves_reach_every_window_when_there_is_one_app() {
        let mut s = session(&[10], 0);
        s.apps.retain(|app| app.windows.len() > 1);
        s.selected = Selection { app: 0, window: 0 };
        assert_eq!(walk(&mut s, Move::NextApp, 3), [11, 12, 10]);
        assert_eq!(walk(&mut s, Move::PreviousApp, 3), [12, 11, 10]);
    }

    #[test]
    fn app_moves_skip_the_list_and_land_on_its_last_used_window() {
        let mut s = session(&[1], 0);
        assert_eq!(walk(&mut s, Move::NextApp, 3), [11, 20, 1]);
        assert_eq!(walk(&mut s, Move::PreviousApp, 3), [20, 11, 1]);
    }

    #[test]
    fn going_back_to_an_app_undoes_leaving_it() {
        let mut s = session(&[11, 12], 11);
        assert_eq!(s.window().hwnd, 12);
        assert_eq!(walk(&mut s, Move::NextApp, 1), [20]);
        assert_eq!(walk(&mut s, Move::PreviousApp, 1), [12]);
    }

    #[test]
    fn window_moves_stay_inside_the_app() {
        let mut s = session(&[12], 0);
        assert_eq!(walk(&mut s, Move::NextWindow, 2), [10, 11]);
        assert_eq!(walk(&mut s, Move::PreviousWindow, 2), [10, 12]);
    }

    #[test]
    fn closing_keeps_the_highlight_nearby_until_nothing_is_left() {
        let mut s = session(&[12], 0);
        let mut seen = vec![];
        while s.remove(&[s.window().hwnd]) {
            seen.push(s.window().hwnd);
        }
        assert_eq!(seen, [11, 10, 20, 1]);
    }

    #[test]
    fn closing_an_app_keeps_only_the_windows_that_refused() {
        let mut s = session(&[12], 0);
        assert!(s.remove(&[10, 12]));
        assert_eq!(s.window().hwnd, 11);
        assert!(s.remove(&[11]));
        assert_eq!(s.window().hwnd, 20);
        assert_eq!(s.apps.len(), 2);
    }
}

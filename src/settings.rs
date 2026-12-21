//! Two small text files in %APPDATA%\BetterTab. `settings.ini` belongs to the user and is only
//! created when they ask to edit it. `order.txt` is kept up to date by the app.

use std::{env, fs, io, path::PathBuf};

const TEMPLATE: &str = "\
# BetterTab settings. Changes apply the next time you press Alt+Tab.
#
# Leave an app out of the switcher. Use the name shown under its icon, or its .exe name:
# hide = Razer Synapse
#
# Show a different name under an icon:
# name = WindowsTerminal.exe > Terminal
#
# Icons keep the order listed in order.txt, in this folder. Move a line to move an icon.
";

fn file(name: &str) -> Option<PathBuf> {
    Some(PathBuf::from(env::var_os("APPDATA")?).join("BetterTab").join(name))
}

fn write(name: &str, text: &str) -> io::Result<PathBuf> {
    let path = file(name).ok_or(io::ErrorKind::NotFound)?;
    fs::create_dir_all(path.parent().expect("file() always joins a folder"))?;
    fs::write(&path, text)?;
    Ok(path)
}

/// A file that does not exist yet reads as empty.
fn read(name: &str) -> io::Result<String> {
    match fs::read(file(name).ok_or(io::ErrorKind::NotFound)?) {
        Ok(bytes) => Ok(String::from_utf8_lossy(&bytes).trim_start_matches('\u{feff}').to_owned()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(error),
    }
}

#[derive(Default)]
pub struct Settings {
    hide: Vec<String>,
    names: Vec<(String, String)>,
}

impl Settings {
    pub fn load() -> Self {
        Self::parse(&read("settings.ini").unwrap_or_default())
    }

    fn parse(text: &str) -> Self {
        let mut settings = Self::default();
        for line in text.lines().filter(|line| !line.trim_start().starts_with('#')) {
            let Some((option, value)) = line.split_once('=') else { continue };
            match (option.trim(), value.split_once('>')) {
                ("hide", _) => settings.hide.push(value.trim().to_lowercase()),
                ("name", Some((app, name))) => {
                    settings.names.push((app.trim().to_lowercase(), name.trim().to_owned()));
                }
                _ => {}
            }
        }
        settings
    }

    /// The name to show for an app, or `None` when the user hides it. `key` is lowercase.
    pub fn display_name(&self, key: &str, name: &str) -> Option<String> {
        let lower = name.to_lowercase();
        let is_app = |entry: &str| entry == key || entry == lower;
        let renamed = self.names.iter().find(|(app, _)| is_app(app)).map(|(_, to)| to.as_str());
        let shown = renamed.unwrap_or(name);
        let hidden = self.hide.iter().any(|h| is_app(h) || *h == shown.to_lowercase());
        (!hidden).then(|| shown.to_owned())
    }

    /// Path of `settings.ini`, created from the template the first time.
    pub fn file_to_edit() -> io::Result<PathBuf> {
        match file("settings.ini").filter(|path| path.exists()) {
            Some(path) => Ok(path),
            None => write("settings.ini", TEMPLATE),
        }
    }
}

/// Sorts apps into their remembered places. An app seen for the first time goes to the end.
pub fn sort_by_remembered_order<T>(apps: &mut [T], key: impl Fn(&T) -> &str) {
    let saved = read("order.txt");
    let lines = saved.as_deref().unwrap_or_default().lines();
    let mut order: Vec<String> =
        lines.map(|l| l.trim().to_lowercase()).filter(|l| !l.is_empty()).collect();
    let known = order.len();
    for app in apps.iter() {
        if !order.iter().any(|entry| entry == key(app)) {
            order.push(key(app).to_owned());
        }
    }
    apps.sort_by_key(|app| order.iter().position(|entry| entry == key(app)));
    // After a failed read, writing would replace the saved order with a new one.
    if saved.is_ok() && order.len() > known {
        // Without a writable profile the order still holds for this press, so carry on.
        let _ = write("order.txt", &(order.join("\r\n") + "\r\n"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hides_and_renames_by_shown_name_or_exe() {
        let s = Settings::parse(
            "# hide = Discord\nhide = Razer Synapse\n hide=STEAM.exe\nname = wt.exe > Terminal\njunk\n",
        );
        assert_eq!(s.display_name("discord.exe", "Discord").as_deref(), Some("Discord"));
        assert_eq!(s.display_name("rzsynapse.exe", "Razer Synapse"), None);
        assert_eq!(s.display_name("steam.exe", "Steam Client"), None);
        assert_eq!(s.display_name("wt.exe", "Windows Terminal Host").as_deref(), Some("Terminal"));
    }

    #[test]
    fn the_template_changes_nothing() {
        let s = Settings::parse(TEMPLATE);
        assert_eq!(s.display_name("rzsynapse.exe", "Razer Synapse").as_deref(), Some("Razer Synapse"));
        assert!(s.names.is_empty());
    }
}

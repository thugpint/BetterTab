# BetterTab

A calm Alt+Tab for Windows. It shows one icon per app, always in the same order, with no thumbnails.

![BetterTab showing a row of eight app icons, with a list of four open folders under File Explorer](assets/screenshot.png)

- Icons keep their order. You learn where an app is and stop searching for it.
- An app with several windows shows a count, and a list opens under it.
- A quick tap of Alt+Tab returns to the last window without drawing anything.

## Install

You need Windows 11.

1. Download [bettertab.exe](https://github.com/thugpint/BetterTab/releases/latest/download/bettertab.exe) from the latest release.
2. Move it to a folder where it can stay.
3. Run it. An icon appears in the tray, and Alt+Tab opens BetterTab.
4. To start it when you sign in, right-click the tray icon and choose **Start with Windows**.

The `.exe` is not code-signed, so Windows may warn about an unknown publisher the first time you run it. To continue, choose **More info**, then **Run anyway**. GitHub builds each release from the code in this repository, and the [release page](https://github.com/thugpint/BetterTab/releases/latest) lists the file's SHA-256 checksum. If you would rather not trust a download, build it yourself.

To remove BetterTab, turn off **Start with Windows**, choose **Quit BetterTab**, then delete the `.exe` and the folder `%APPDATA%\BetterTab`.

## Keys

Hold Alt, then:

| Key | What it does |
|---|---|
| Tab, Shift+Tab | Next or previous app |
| <kbd>&#96;</kbd>, Shift+<kbd>&#96;</kbd> | Next or previous window of the same app. This is the key above Tab. |
| Arrow keys | Right and Left change the app, Down and Up change the window |
| Delete | Close the highlighted window |
| Esc | Go back to where you were |
| Release Alt | Switch |

Moving to an app highlights the window you used last in it.

You can also point at an icon or a window in the list and click it. The X on an icon closes every window of that app, and the X on a list row closes that window. An app with unsaved work can still ask you to save.

## Settings

Right-click the tray icon and choose **Edit settings**. Changes apply the next time you press Alt+Tab.

```ini
# Leave an app out of the switcher
hide = Razer Synapse

# Show a different name under an icon
name = WindowsTerminal.exe > Terminal
```

`order.txt`, in the same folder, holds the icon order. Move a line to move an icon.

## What it can see

BetterTab uses a Windows keyboard hook, because Windows reserves Alt+Tab and offers no other way to replace it. Windows calls the hook for every key press. The hook acts on Tab while Alt is down, and on Esc while the switcher is open. It passes every other key on and stores none of them. When it takes Tab it also sends one unassigned key code, so that the app you are leaving does not open its menu bar. The code is `on_key` in [src/main.rs](src/main.rs).

BetterTab makes no network connections. It writes `settings.ini` and `order.txt` in `%APPDATA%\BetterTab`, and one registry value if you turn on **Start with Windows**.

## Limits

- While a window running as administrator has focus, you get the normal Windows switcher. Run BetterTab as administrator to change that.
- It cannot appear over a game in exclusive fullscreen. Use borderless mode.
- It lists windows on the current virtual desktop only.
- Web apps installed from a browser are grouped with that browser.

## Resource use

Measured on one Windows 11 PC with 6 to 9 apps open: no measurable CPU use while idle, about 10 MB of private memory, 1 to 3 ms to draw the panel, and about 0.5 ms to redraw it after a Tab press. The `.exe` is about 300 KB.

To time it on your PC, run `cargo test --release timings -- --ignored --nocapture`.

## Build from source

You need [Rust](https://rustup.rs) and the Visual Studio C++ build tools.

```powershell
cargo build --release
```

The program is `target\release\bettertab.exe`.

## License

[MIT](LICENSE)

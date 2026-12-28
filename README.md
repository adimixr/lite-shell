# lite-shell

A small desktop customizer for Windows 11: live wallpaper, a glass taskbar and a media notch, in one program of under 1 MB.

![The Wallpaper and Taskbar pages of the lite-shell window, in dark and light mode](docs/screenshot.png)

- **Live wallpaper.** Videos, GIFs and pictures behind the desktop icons, on every monitor. Playback pauses while windows cover the desktop, the screen is locked or off, or battery saver is on.
- **Glass taskbar.** Makes the taskbar background clear, or blurs the wallpaper beneath it.
- **Media notch.** A pill at the top of the screen that shows what is playing in Spotify, your browser or any other app that reports to Windows, with buttons and a seek bar. It never covers a window's minimize, maximize or close button.

No account, no network access, no telemetry, no administrator rights.

## Requirements

- Windows 11 version 24H2 (build 26100) or later, x64
- Any graphics card with Direct3D 11 support

## Install

1. Download the zip from the Releases page and extract it to a folder you want to keep, such as `%LOCALAPPDATA%\Programs\lite-shell`.
2. Keep `lite-shell.exe` and `taskbar_tap.dll` together.
3. Run `lite-shell.exe`. Its window opens, and it adds itself to your Start menu. If you move the folder later, run it once from the new place.

Windows SmartScreen may warn you because the program is not signed. You can check that a download is genuine:

```powershell
(Get-FileHash lite-shell-*-x64.zip).Hash              # compare with the .sha256 file
gh attestation verify lite-shell-*-x64.zip --repo OWNER/REPO   # proves GitHub built it from this source
```

Replace `OWNER/REPO` with the two names after `github.com/` in the address of this page.

**To uninstall:** turn off *Use on the lock screen too* on the *Wallpaper* page if you used it, and *Start with Windows* and *Show in the Start menu* on the *General* page, choose *Exit lite-shell*, then delete the program folder and `%LOCALAPPDATA%\lite-shell`. If a file is still in use, sign out and in again first.

## Use

Everything is set in the lite-shell window, and changes apply at once.

| Page | What it does |
| --- | --- |
| Wallpaper | Choose, pause or remove a video, GIF or picture, decide when it pauses by itself, and use it on the lock screen too (off until you choose) |
| Taskbar | *Normal*, *Clear* or *Glass*, and how the glass looks. Glass needs a wallpaper set in lite-shell. |
| Notch | *Off*, *Hide behind windows* (default), *Always visible*, or *Visible, clicks pass through*, and its shortcut |
| General | *Start with Windows* (off until you choose), *Show in the Start menu* (on), and the settings file |

**Closing the window leaves lite-shell running.** To bring it back, press the Windows key and type `lite`. You can also pin lite-shell to the taskbar while its window is open. *Exit lite-shell* stops it and restores your normal wallpaper and taskbar.

Press **Ctrl+Alt+M** to bring up the notch while it is hidden. You can change the letter on the *Notch* page.

The settings are kept in `%LOCALAPPDATA%\lite-shell\config.toml`. If you edit the file yourself, the changes apply when you next open or click the window.

```toml
[wallpaper]
file = 'C:\Videos\sea.mp4'
pause_when_covered = true
pause_on_battery_saver = true
lock_screen = false      # a still of the wallpaper on the lock screen

[taskbar]
style = "glass"          # normal, clear, glass

[glass]                  # 0.0 to 1.0
blur = 0.5
tint = 0.35
rim = 0.6
refraction = 0.5

[notch]
mode = "auto-hide"       # off, auto-hide, slim, click-through
hotkey = "M"             # with Ctrl+Alt
hide_after_pause_seconds = 30

[general]
start_menu = true        # keep an entry in the Start menu
```

For scripts: `lite-shell --background` starts it without the window, `--reload` reads the settings again, and `--quit` ends it.

### File types

MP4 with H.264, GIF, JPEG, PNG and BMP always work. Other videos (HEVC, AV1, VP9, MKV, WebM) and WebP pictures depend on the codecs installed in Windows. Wallpapers are always silent.

## How the taskbar feature works

Windows has no setting for this, so lite-shell loads a small DLL, `taskbar_tap.dll`, into Explorer through XAML Diagnostics, the interface that Visual Studio uses to inspect apps. The DLL changes the opacity of two background shapes and nothing else. It puts them back when you switch the style off, exit, or if lite-shell crashes.

You should know that:

- It is off until you turn it on, and nothing else depends on it.
- Some antivirus programs distrust any program that loads code into Explorer.
- It cannot run together with TranslucentTB, Windhawk taskbar mods or similar tools.
- Explorer crashed once during testing, just after the style was applied, and restarted by itself. About 1,800 further attempts did not repeat it, so the cause is unknown.
- A Windows update can break it. If Explorer restarts right after the style is applied, lite-shell turns the style off by itself.

## Known limits

- Glass is drawn into the wallpaper, so it shows the wallpaper and not the windows behind it. Over a window, the notch is solid.
- A taskbar that hides automatically gets no glass.
- The lock screen shows a still picture, because Windows does not let apps play a video there. The picture stays when you exit lite-shell. If you choose another one in the Windows settings, lite-shell leaves it alone until you change the wallpaper. On a PC managed by a company or school, a policy may decide what the lock screen shows.
- The notch appears on the primary monitor only.
- Looping videos show a gap of about two frames.
- Playing a 1080p60 video takes roughly 150 to 230 MB, most of it in the graphics driver. Measured on one PC with integrated graphics; yours will differ. A 4K video takes about 400 to 550 MB, so prefer a video the size of your screen.

## Build

You need [Rust](https://rustup.rs) and the Visual Studio C++ build tools with a Windows 11 SDK.

```powershell
.\scripts\build.ps1      # writes dist\lite-shell-<version>-x64.zip
cargo test               # unit tests
```

[docs/architecture.md](docs/architecture.md) explains the design and [CONTRIBUTING.md](CONTRIBUTING.md) how to work on it. Report security problems as described in [SECURITY.md](SECURITY.md).

## License

[MIT](LICENSE). Notices for the libraries it includes are in [THIRD-PARTY.md](THIRD-PARTY.md).

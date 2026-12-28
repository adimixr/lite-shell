# Architecture

lite-shell is one process, `lite-shell.exe`, plus one DLL, `taskbar_tap.dll`, that runs inside Explorer when taskbar styling is on.

| Crate | Job |
| --- | --- |
| `app` | The window, settings, and deciding what runs when |
| `engine-wallpaper` | One wallpaper window per monitor: playback, pictures, GIFs, glass |
| `engine-glass` | Direct3D 11 device and the glass shaders, compiled at build time |
| `engine-notch` | The notch windows, drawing, and the system's media sessions |
| `window-watch` | Where other windows and their buttons are, and when that changes |
| `taskbar-tap` | The DLL inside Explorer |
| `tools/*` | Checks that need a real desktop. Not shipped. |

## Threads

| Thread | Does | Waits for |
| --- | --- | --- |
| Main | Settings window, notch windows, all decisions | Window messages |
| `notch-media` | Talks to media players | A media event |
| `wallpaper-window`, per monitor | Owns the desktop child window | Window messages |
| `wallpaper-render`, per monitor | Decoding and drawing | Commands; each frame while playing |

The main thread never waits for another thread while running. The wallpaper window has its own thread because a child window shares its input queue with its parent, here Explorer's desktop: a slow frame must not freeze the desktop.

The app's window procedure only posts messages or sets one-shot timers. `App` is therefore never entered twice, and dialogs, which run their own message loop, do not hold on to it.

## Settings window

It exists only while it is open, so it costs next to nothing the rest of the time. It consists of ordinary Windows controls, which gives keyboard and screen reader support, but draws them itself with Direct2D in software.

The window holds no settings of its own. A click calls a function in `app.rs`, which applies and saves the change and then tells the window to read everything again. The controls therefore show what is really set, whoever changed it.

## Lock screen

`lockscreen.rs` in the `app` crate sets a still through `Windows.System.UserProfile.LockScreen`, on its own thread because Windows can take a moment. Windows keeps the picture when the app ends, so lite-shell has to remember what was there before: `lock-screen.txt` in the data folder names the wallpaper in use and the previous file, and `lock-screen-before.png` holds the previous picture in case that file is gone. The record is written before the change, so that it can be undone after a crash. If the lock screen no longer shows our picture, someone chose another one, and switching off leaves it alone.

## Wallpaper

Since Windows 11 24H2, `Progman` has the style `WS_EX_NOREDIRECTIONBITMAP` and holds the icons (`SHELLDLL_DefView`) and Windows' own wallpaper (`WorkerW`) as children. Our window is a layered child of `Progman`, placed directly below the icons. The older method of using a separate top-level `WorkerW` does not fit this layout, and lite-shell does not support it.

When Explorer restarts, it destroys the window and broadcasts `TaskbarCreated`. The app then creates a new window and hands it to the running render thread, so playback continues where it was.

Videos go through `IMFSourceReader` and the Direct3D 11 video processor, without copying frames through main memory. `IMFMediaEngine` would be simpler but kept over 100 MB after a pause. After 30 seconds paused, or before another wallpaper opens, the decoder is closed and only the last frame is kept. Graphics drivers return the memory of a decoder only with the device it belongs to, so the device is replaced too. The new one draws into a second surface of the same window before the old one goes, so nothing flickers. GIFs are decoded one frame at a time, because all frames together could take gigabytes.

If the graphics driver is reset, everything is created again and the video continues.

## Glass

Glass needs the pixels behind it, and an app cannot read those of other apps' windows without screen capture. Two facts avoid the problem:

- Normal windows do not go below the taskbar, so the only thing behind it is the wallpaper.
- The notch looks good solid over a window.

So the wallpaper engine draws the glass **into the wallpaper**, below the taskbar and below the notch. The taskbar background is transparent, and the notch is translucent where no window is behind it. Nothing is shared between processes.

Each glass area is copied, blurred at half, quarter and eighth size (dual Kawase), and drawn back with refraction, tint and a bright rim.

## Notch

**Two windows.** One draws everything and lets clicks through. The other is nearly invisible, has exactly the pill's shape and takes the clicks. A single window cannot do both, because `HTTRANSPARENT` passes clicks only to windows of the same thread.

**Never over caption buttons.** For each visible window near the notch, `window-watch` takes the button area that DWM reports. Some apps report nothing or nonsense, so the top-right 220 x 40 DIP is assumed then. If the pill would touch such an area, it hides. If only the expanded pill would, it does not expand. When called up by its hotkey, it moves to the nearest free place.

**Events, not polling.** Moving windows create a flood of location events, so only the foreground window's thread is watched for them, and bursts are merged. There are no repeating timers, except one per second while the seek bar is visible and moving.

## Taskbar

`InitializeXamlDiagnosticsEx` loads the DLL into Explorer, which then gets a list of all XAML elements and every later change. The DLL sets the opacity of `BackgroundFill` and `BackgroundStroke` to zero, if they belong to an element whose class starts with `Taskbar.`, and remembers the old value.

Its thread waits for two things: a stop event, and the end of the lite-shell process. Either one restores the taskbar, which covers crashes too.

- XAML objects belong to one thread, so they are only touched there.
- A panic must not reach Explorer. Entry points use `catch_unwind`, and the DLL has its own build profile with `panic = "unwind"`. A wrong build stops with a compile error.
- The DLL never unloads, because Explorer may still be running its code. The app loads a private copy so the installed file can be replaced.
- Only one XAML diagnostics client can be attached at a time. If another tool is attached, styling fails and the user is told.

## Cost

Measured on Windows 11 25H2 with a Radeon 860M and one 1920x1200 display. Integrated graphics share main memory, so the two memory columns overlap.

| Wallpaper engine alone | Private memory | Graphics memory | CPU, one core |
| --- | --- | --- | --- |
| Photo | 50 MB | 34 MB | 0% |
| 1080p60 video | 145 to 210 MB | 130 to 143 MB | 6 to 12% |
| Same, paused | 145 MB | 130 MB | 0% |
| Same, decoder closed | 50 to 105 MB | 42 MB | 0% |

The graphics driver decides most of this. The range for the closed decoder is the driver sometimes keeping memory it no longer needs.

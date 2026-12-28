# Contributing

Read [docs/architecture.md](docs/architecture.md) first. It explains why several obvious approaches do not work.

## Before you open a pull request

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test
cargo build --profile release-tap -p taskbar-tap
```

If you changed one of these parts, also run its check on a real desktop:

| Part | Check |
| --- | --- |
| Notch, window-watch | `cargo run --release -p notch-check -- test` moves dummy windows around and tests every caption button. Keep your hands off the mouse for a minute. |
| Settings window | `cargo run --release -p lite-shell --features test-instance` runs next to an installed copy. Set `LITE_SHELL_TEST_FOLDER` to an empty folder first. `LITE_SHELL_TEST_THEME` (`light`, `dark`, `contrast`) and `LITE_SHELL_TEST_DPI` change its look. Try it with the keyboard alone. |
| Media | `cargo run --release -p notch-check -- test-media SOUND PICTURE` with two full paths |
| Wallpaper | `cargo run --release -p wallpaper-check -- pause VIDEO`, and `lost VIDEO` for graphics driver resets |
| Taskbar | Build with `scripts\build.ps1`, turn the style on, end `lite-shell.exe` in Task Manager: the taskbar must return to normal. |

## Rules

- **Nothing may crash Explorer.** Code in `crates/taskbar-tap` runs inside it. Every function that Windows calls goes through `guard`, and the crate is built with its own profile. Keep that crate small.
- **The notch never covers caption buttons**, in any mode. If you are not sure where a window's buttons are, hide.
- **Idle means idle.** No repeating timers while nothing is moving.
- **Do not copy code** from TranslucentTB, Windhawk mods, Lively Wallpaper or other GPL projects. This project is MIT licensed.
- Do not log file names, media titles or other personal details.

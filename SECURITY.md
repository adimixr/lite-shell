# Security

## Reporting a problem

Please do not open a public issue. Use **Report a vulnerability** on the repository's *Security* tab. Only the latest release gets fixes.

## What lite-shell does and does not do

- It runs with your normal user rights and never asks for more.
- It makes no network connections and collects nothing.
- It writes to `%LOCALAPPDATA%\lite-shell` (settings, a log of at most about 256 KB, a copy of its DLL). Only if you turn on *Use on the lock screen too*, it changes your lock screen picture, and keeps a copy of the new and the previous picture in the same folder. It keeps a shortcut, `lite-shell.lnk`, in your own Start menu folder unless you turn off *Show in the Start menu*. Only if you turn on *Start with Windows*, it writes the value `lite-shell` under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
- The log holds events and error codes, never file names or media titles.
- Only if you turn on taskbar styling, it loads `taskbar_tap.dll` into your own `explorer.exe`.

## What counts as a vulnerability

- A wallpaper file, album picture or media title that crashes lite-shell or makes it run code
- Another user, or a program with fewer rights, gaining something through lite-shell
- Loading a DLL from a place where it should not
- Private information in the log

Not in scope: attacks by a program that already runs with your rights. Such a program can control your desktop without lite-shell.

Pictures and videos are decoded by Windows itself, so keep Windows and its codecs up to date.

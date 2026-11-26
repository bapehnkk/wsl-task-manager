# WSL Task Manager

[Русская версия](README.ru.md)

Windows Task Manager shows all of WSL 2 as one line: `VmmemWSL`, 14 GB, no details. WSL Task Manager is a small native Windows app that shows what is inside that number: Linux processes grouped by program and project folder, Docker containers, and how much of the memory is just Linux file cache that Windows could have back.

A single 5 MB `.exe`, written in Rust. It uses about 0.3% of one CPU core while it runs.

## What you get

- The first card shows the `VmmemWSL` number Windows sees. The second splits it into programs, file cache, and memory Linux has already freed but Windows hasn't taken back yet. The third is WSL's CPU load. The first and third have a short history graph.
- Processes are grouped by program and working folder (`~/my-project`): Chrome profiles, a Next.js dev server with its workers, node and python scripts, MCP servers. Expand a group to see every process with its PID and full command line. Sort by any column, search, use the keyboard.
- Docker containers sit in the same table, with memory, CPU, compose project folder, image, status and ports. You can stop or restart them from the right-click menu.
- The "Free cache" button drops the Linux page cache, and Windows gets the memory back within seconds. Auto mode does this whenever the cache grows past a threshold (2 GB by default, at most once every 5 minutes).
- You can end a process or a whole group (SIGTERM), open its folder in Explorer, or shut WSL down.
- The interface is in English or Russian. It follows the Windows display language, and you can change it in Settings.
- It can start with Windows, minimized, so auto mode keeps working.

## Why VmmemWSL gets so big

Linux keeps every file it reads in memory in case it's needed again. Inside WSL that cache counts toward `VmmemWSL`. On a machine where agents, `git` and databases read a lot of files, it can reach 10 GB while the actual programs use 3.

WSL has `autoMemoryReclaim=gradual` for this, but it only frees memory when the VM is idle. If something keeps the VM busy, the cache just stays. Dropping it by hand is safe: pending writes are flushed first and only clean copies of files on disk are thrown away. The only cost is that the next few file reads come from disk instead of memory.

On the machine this was written on, auto mode took `VmmemWSL` from 12.5 GB to 5.1 GB in one minute.

## Install

1. Download `WslTaskManager.exe` from [Releases](../../releases).
2. Run it. There is no installer.

Settings live in `%APPDATA%\WslTaskManager\settings.ini`. "Start with Windows" adds an entry under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, and turning it off removes it.

Windows may show a SmartScreen warning the first time, because the binary isn't signed. You can check it against the `.sha256` file next to it on the release page, or build it yourself.

## Requirements

- Windows 10 or 11 with WSL 2.
- A default WSL distro with `bash`, `ps` and `awk` (Ubuntu, Debian and Fedora all have them).
- Docker Desktop, if you want to see containers. Without it, the containers just don't show up.

Freeing the cache runs `wsl -u root`, so it doesn't ask for your sudo password.

## Build from source

```
cargo build --release
```

The result is `target/release/wsl-task-manager.exe`. You need a recent stable Rust toolchain with the MSVC target.

## How it works

- One long-running `bash` loop inside the default distro sends a snapshot of `/proc` every 2 seconds. The app doesn't start a new `wsl.exe` for each refresh.
- Docker data comes from the engine's named pipe (`\\.\pipe\docker_engine`), the same API `docker.exe` uses, without starting a process each time.
- The `VmmemWSL` number is the process's private working set, read with `NtQuerySystemInformation`. It's the same value Task Manager shows.
- The UI is [egui](https://github.com/emilk/egui) and only redraws when new data arrives or you move the mouse.

## Keyboard

| Key | Action |
| --- | --- |
| ↑ / ↓ | Move the selection |
| → / ← or Enter | Expand or collapse a group |
| Double-click | Expand or collapse a group |
| Del | End the selected process or group, or stop the selected container |
| Ctrl+F | Search |
| Esc | Clear the search |
| F5 | Refresh now |

## Command line

| Flag | What it does |
| --- | --- |
| `--minimized` | Start minimized (used by "Start with Windows") |
| `--lang en` / `--lang ru` | Use this language for this run |
| `--show-settings` | Open Settings on start |
| `--screenshot out.bmp [--expand]` | Render one frame with live data, save it, and exit |

## Limitations

- A group's memory is the sum of its processes' RSS. Memory they share (Chrome does this a lot) is counted more than once, same as in `htop`.
- Only the default WSL distro is shown, plus Docker Desktop's containers.
- Auto mode works while the app is running, so turn on "Start with Windows" if you want it all the time.

## License

[MIT](LICENSE)

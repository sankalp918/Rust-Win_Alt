# Rust-Win_Alt

Fast, safe Rust replacements for slow built-in Windows tools. Three small
desktop programs for Windows (they also run on Linux), written in Rust from
scratch:

- **Task Manager** (`rust-task-manager.exe`): live process list, End task with
  identity checks, performance charts.
- **Explorer** (`rust-explorer.exe`): a file manager with a breadcrumb bar,
  sortable list, copy/move with progress, Recycle Bin delete, rename, new
  folder, properties, search across subfolders, and a disk-usage treemap.
- **Event Viewer** (`rust-eventviewer.exe`): reads the Windows event logs
  directly through the Event Log API, newest first, with filters pushed into
  the query and messages formatted only for the rows on screen.

All three are ordinary programs. They do not replace the built-in tools, do
not install a service or driver, never touch the registry, write no files of
their own, and contain no network code at all. Every dependency comes from
crates.io and is checked by `cargo audit` in CI.

| | |
|---|---|
| ![task manager](docs/processes.png) | ![explorer](docs/explorer.png) |
| ![event viewer](docs/eventviewer.png) | ![benchmark](docs/eventviewer-benchmark.png) |

## Getting started on Windows

Either download the built programs or build them yourself. Both routes end
with three `.exe` files that run from any folder; there is no installer and
nothing to uninstall except the files.

### Option A: download from GitHub Actions (no tools needed)

1. Open the repository's **Actions** tab, pick the latest green run on `main`.
2. Under **Artifacts** download `windows-binaries` and unzip it anywhere, for
   example `C:\Tools\rust-win-alt`.
3. Double-click `rust-task-manager.exe`, `rust-explorer.exe` or
   `rust-eventviewer.exe`.

The files are not code-signed, so the first launch shows the SmartScreen
"Windows protected your PC" box. Click **More info** and then **Run anyway**.
This appears for every unsigned program and is not a verdict on the code; you
can compare the download with the CI job that produced it, or use Option B.

### Option B: build from source

1. Install Rust: download `rustup-init.exe` from <https://rustup.rs> and run
   it with the defaults (this installs the `stable-x86_64-pc-windows-msvc`
   toolchain and `cargo`).
2. Install the Microsoft linker if rustup asks for it: **Visual Studio Build
   Tools** (free) with the **Desktop development with C++** workload. rustup
   offers to install this for you at the end of step 1; accepting is enough.
3. Open a new terminal (so `cargo` is on the PATH) and run:

```
git clone https://github.com/sankalp918/Rust-Win_Alt.git
cd Rust-Win_Alt
cargo build --release
```

4. The programs are in `target\release\`:

```
target\release\rust-task-manager.exe
target\release\rust-explorer.exe
target\release\rust-eventviewer.exe
```

The first build takes a few minutes (it compiles `egui` and `windows-sys`);
later builds take seconds. `cargo test --workspace` runs the whole test suite
on Windows, including the live Event Log and process-termination tests that
only run there.

### Event Viewer notes

- Run it as a normal user. The **Security** log is readable only by
  administrators; selecting it shows an "Access denied" status line instead
  of an elevation prompt. Right-click the exe and choose **Run as
  administrator** if you need that log.
- Nothing is written: the program never clears, exports or subscribes to a
  log. The only Event Log API functions linked are the read and format ones.

## Task Manager

- Live process list: name, PID, status, user, CPU %, memory, disk read and write rates.
- Click a column header to sort; small counter jitter does not reorder rows,
  and the order is pinned while your pointer is over the table.
- Type to filter by name, PID or user.
- End task from the button, the right-click menu, or the Delete key, always
  with a confirmation. Kernel, session and the task manager's own process are
  refused up front with an explanation.
- Performance page: CPU, memory, swap, process count, uptime, and per-core charts
  over the last 120 samples (two minutes at the default 1 s update speed).
- Update speed from 0.5 s to 5 s. Zero CPU use between samples: the window
  repaints only when a new sample arrives or you interact with it.

### Safety design

- **Process identity is PID plus creation time.** Every End task re-reads the
  process right before acting and refuses if the PID now belongs to something else.
- **No elevation.** Runs as a normal user. Processes you cannot end report
  "access denied" instead of asking for administrator rights.
- **`unsafe` is forbidden** everywhere except one small Windows module that
  wraps four Win32 calls to end a process through a handle it holds, so the
  PID cannot be reused between the identity check and the termination. All
  other OS access goes through the `sysinfo` crate.

## Explorer

- Breadcrumb path bar; click the empty part to type a path (relative names
  resolve against the folder on screen). Back, Forward, Up, and a sidebar
  with Quick access and drives.
- Folders-first natural sort (`file2` before `file10`) on Name, Date, Type or
  Size; type to filter; Ctrl+H shows hidden items.
- Click, Ctrl-click and Shift-click selection; Ctrl+A; double-click or Enter
  to open; folders, links and junctions to folders are entered in place,
  everything else opens with its associated program.
- Cut, Copy, Paste (Ctrl+X/C/V, or the right-click menu, including
  "Paste into" a folder). Copies run on a worker thread with a progress bar
  and a Cancel button.
- Delete moves to the Recycle Bin (freedesktop Trash on Linux) after a
  confirmation that lists the items. Nothing is ever deleted permanently by
  this program.
- Rename (F2) with the name preselected, New folder (Ctrl+Shift+N), Properties
  (Alt+Enter) with a folder size computed in the background.
- Large folders stream in: the first 128 entries appear immediately, the rest
  in batches. A 50 000-file folder loads in about a second and the window
  stays idle (no repaints) afterwards.
- **Search across subfolders**: tick *Include subfolders* next to the search
  box. Matches stream in breadth-first (shallow hits first) with their
  location shown next to the name; right-click a hit for *Open location*.
  Links and junctions are never followed and results stop at 10 000.
- **Disk usage**: right-click a folder (or the empty area) and choose *Disk
  usage*. A worker scans the folder and paints a squarified treemap: tile
  area is proportional to bytes, folders nest, hover shows size and share,
  click a folder tile to zoom, *Up* / *Top* to zoom out, *Open folder* to
  navigate there. Each folder keeps its 64 largest files and folds the rest
  into one tile, so a million-file drive costs kilobytes, not gigabytes.

| | |
|---|---|
| ![search across subfolders](docs/explorer-search.png) | ![disk usage treemap](docs/explorer-usage.png) |

### Safety design

- **Nothing goes through a shell.** Paths are passed as single arguments to
  `ShellExecuteW` / `xdg-open`; the program never builds a command line.
- **Copies are all-or-nothing.** Data is written to a hidden staging file next
  to the destination and published with an atomic no-clobber rename (`link(2)`
  on Unix), so an existing file is never replaced, even by a race with another
  program. On error or Cancel the staging file is removed and nothing this
  operation created is left behind. Rollback never touches a file another
  process created.
- **Symbolic links and junctions are never followed** by copy, move, size or
  trash. Links inside a folder are skipped and reported, not dereferenced.
- **Names are validated** with the Windows rules on every platform: no
  separators, reserved device names, trailing dots or spaces, control
  characters, or invisible bidi/zero-width characters that could disguise an
  extension.
- **Copies drop setuid/setgid/sticky bits**; only read/write/execute survive.
- **Recycle Bin, never destroy.** The Windows delete asks the shell for the
  undo-able operation and keeps its warning for items that cannot be recycled.
- **`unsafe` is forbidden** everywhere except one Windows module with three
  shell calls (open, recycle, list drives) and one non-replacing file move
  (`std::fs::rename` would overwrite on Windows; `MoveFileExW` with no flags
  refuses to).

## Event Viewer

The built-in Event Viewer is slow for three reasons that have nothing to do
with the logs themselves: it is an MMC snap-in (COM marshalling for every
row), it formats the message text of every event it loads, and its filters
run after the load. This program does the opposite:

- **Direct API, newest first.** `EvtQuery` with `EvtQueryReverseDirection`
  returns the latest events in the first page; nothing is read that is not
  shown. The first page of a 200 000-record log arrives in milliseconds.
- **Filters pushed into the query.** Levels, event IDs (ranges and
  exclusions, `100,200-202,-201`), sources and time windows become an XPath
  query the service evaluates. Free text is matched client-side within a
  bounded scan budget, so a filter never reads the whole log into memory.
- **Lazy messages.** Message text is formatted (`EvtFormatMessage`) only for
  the rows currently visible, on a worker thread, most recent first.
- **Bounded memory.** At most 200 000 rows are kept; the message queue and
  scan budgets are fixed. Idle, the window issues zero repaints.
- A **Benchmark** button measures, on your machine, the time to the first
  page, the time to load 10 000 events, and the time to format 100 messages,
  with a Copy button for the numbers.
- Keyboard: F5 refresh, arrows / PageUp / PageDown / Home / End move (End
  keeps paging until the log is exhausted), Ctrl+C copies the selected row,
  Escape clears the selection.

### Safety design

- Read-only by construction: the only Event Log functions linked are query,
  next, render, open-publisher-metadata, format-message, channel enumeration
  and log info. There is no code path that can clear, export, subscribe to
  or modify a log.
- XPath is built only from numbers and from provider names made of safe
  characters; any other text is matched client-side, never interpolated.
- `unsafe` lives in one audited module (`crates/ev-probe/src/win.rs`) with
  RAII handles; every other crate forbids it.

## Making them the default tools (optional)

Out of the box the three programs sit beside the built-in ones. Nothing in
the code changes system settings, so "replacing" a native tool is a
setting you apply yourself, per machine, and can undo. The honest summary:
Task Manager and Event Viewer can be redirected cleanly; Explorer can be
made the one-click way to open folders but must not be swapped out.

`scripts\make-default.ps1` applies and removes all of it. Copy the three
`.exe` files to a permanent folder first (for example `C:\Tools\rust-win-alt`),
because the settings point at absolute paths:

```
# elevated PowerShell, from the repository folder
powershell -ExecutionPolicy Bypass -File scripts\make-default.ps1 -Install -BinDir C:\Tools\rust-win-alt
powershell -ExecutionPolicy Bypass -File scripts\make-default.ps1 -Status
powershell -ExecutionPolicy Bypass -File scripts\make-default.ps1 -Restore
```

Add `-TaskManager`, `-EventViewer` or `-ExplorerMenu` to do only one part;
`-ExplorerMenu` alone does not need elevation.

What each part does, and how to do it by hand:

- **Task Manager** (Ctrl+Shift+Esc, Ctrl+Alt+Del, the taskbar menu, Win+X):
  Windows launches `taskmgr.exe`, and a `Debugger` value under
  `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution
  Options\taskmgr.exe` makes it start that program instead, with the
  original command line appended (which `rust-task-manager.exe` ignores).
  This is the same switch Sysinternals Process Explorer flips for "Replace
  Task Manager". By hand: create that key and set `Debugger` to the quoted
  full path of `rust-task-manager.exe`. Undo: delete the value.
- **Event Viewer** (Start menu, Win+X, `Run > eventvwr`): the same `Debugger`
  value under `...\Image File Execution Options\eventvwr.exe`. Opening
  `eventvwr.msc` directly still gets the MMC version; the Security log
  still needs an elevated start.
- **Explorer**: do **not** redirect `explorer.exe`. That process is also the
  desktop, taskbar and Start menu; replacing it leaves you with no shell.
  Instead the script adds *Open in Rust Explorer* to the right-click menu
  of folders, folder backgrounds and drives, for the current user only
  (`HKCU\Software\Classes\Directory\shell\RustWinAlt.Explorer` and the
  `Background` and `Drive` equivalents, with command
  `"rust-explorer.exe" "%V"`). On Windows 11 it appears under *Show more
  options*. For **Win+E**, use PowerToys Keyboard Manager: remap the
  shortcut `Win+E` to *Run program* with the path of `rust-explorer.exe`.
  Pinning the exe to the taskbar covers the rest.

Caveats worth knowing before you do this:

- The redirect points at an absolute path. If you move or delete the exe,
  run `-Restore` first (or delete the `Debugger` value), or Task Manager
  will not open until you do.
- Because malware also abuses the Image File Execution Options key, some
  security products warn about any program that writes it. The script
  only writes the two values above and refuses to overwrite a `Debugger`
  it did not set; if your antivirus objects, keep just `-ExplorerMenu`.
- The redirect applies to every user on the machine and survives Windows
  updates; the Explorer menu entry is per user.
- Updating: build or download a new version and overwrite the files in the
  same folder; the settings keep pointing at them.

## Comparing with the built-in tools

You do not strictly need a comparison to use the programs, but it is the
only honest way to say "faster". Three measurements, all on your own machine:

1. **Event Viewer, time to first useful screen.** Open the built-in Event
   Viewer, click *Windows Logs → System* and time how long until the list
   and the first message appear (a phone stopwatch is fine, or a screen
   recording). Then open `rust-eventviewer.exe`, click *System*, and time the
   same. Press **Benchmark** in the Rust viewer for exact numbers and paste
   them into an issue.
2. **Explorer, large folder.** Pick a folder with tens of thousands of files
   (`C:\Windows\System32` has about 5 000; `C:\Windows\WinSxS` has far
   more). Time how long each explorer takes to show the sorted list.
3. **Idle cost.** `scripts\measure.ps1` starts a program, waits for its
   window, lets it settle, then reports idle CPU seconds and private memory
   over ten seconds. Run it for each pair back to back:

```
powershell -ExecutionPolicy Bypass -File scripts\measure.ps1 -Path "$env:windir\System32\mmc.exe" -Args "$env:windir\System32\eventvwr.msc" -Name "Event Viewer (native)"
powershell -ExecutionPolicy Bypass -File scripts\measure.ps1 -Path .\target\release\rust-eventviewer.exe -Name "Event Viewer (rust)"
powershell -ExecutionPolicy Bypass -File scripts\measure.ps1 -Path "$env:windir\System32\Taskmgr.exe" -Name "Task Manager (native)"
powershell -ExecutionPolicy Bypass -File scripts\measure.ps1 -Path .\target\release\rust-task-manager.exe -Name "Task Manager (rust)"
```

Compare like with like: same machine, same user, same log or folder, other
programs closed, each measurement repeated three times. Task Manager is the
one tool where the built-in program is already quick; expect parity there
and a difference on Event Viewer and large folders.

## Layout

| Crate | Purpose |
|---|---|
| `crates/tm-core` | Task manager logic: model, termination policy, sampler thread, history, table view model, chart geometry. Unit tested on any OS. |
| `crates/tm-probe` | Reads the live system via `sysinfo`; native Windows termination. Integration tests run against the real OS. |
| `crates/tm-app` | The task manager `egui` window. |
| `crates/fx-core` | Explorer logic: entry model, name rules, navigation history, sort/filter/selection, calendar maths. Unit tested on any OS. |
| `crates/fx-fs` | Filesystem access: batched listing, copy/move engine, trash, open, drives. Integration and adversarial tests against a temp directory. |
| `crates/fx-app` | The explorer `egui` window, subfolder search worker, disk-usage window. |
| `crates/ev-core` | Event viewer logic: levels, filter grammar and XPath builder, bounded event list, table view model. Unit tested on any OS. |
| `crates/ev-probe` | Event sources: the Windows Event Log API behind a trait, plus a deterministic 200 000-event fixture used on other platforms and in tests. |
| `crates/ev-app` | The event viewer `egui` window, loader and message threads, benchmark. |
| `scripts/measure.ps1` | PowerShell script that times start-up and idle cost of any program for native-vs-Rust comparisons. |
| `scripts/make-default.ps1` | Applies, shows or removes the optional "open these instead of the built-in tools" settings. |

## Building

Windows, on Windows:

```
cargo build --release
target\release\rust-task-manager.exe
target\release\rust-explorer.exe
```

Linux (for development; the event viewer shows a built-in demo log with
`--demo` because there is no Windows Event Log to read):

```
cargo run --release -p fx-app
cargo run --release -p tm-app
cargo run --release -p ev-app -- --demo
```

Cross-compile for Windows from Linux (needs `gcc-mingw-w64-x86-64`):

```
rustup target add x86_64-pc-windows-gnu
cargo build --release --target x86_64-pc-windows-gnu
```

Tests and lints:

```
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo audit
```

The suites in `crates/tm-probe/tests` and `crates/fx-fs/tests` touch the real
system (they start and end a child process, create files in a temp directory,
and use a temporary trash folder). The Windows-only paths (native termination,
`ShellExecuteW`, Recycle Bin) are exercised by the `build-windows` CI job and
by running the programs on Windows.

## Acknowledgements

The layering and the steady-sort idea of the task manager follow the
open-source [open-task](https://github.com/cinderblock/open-task) project
(MIT). The batched listing and staged-copy ideas follow common file manager
practice. No code was copied; this is a clean-room implementation.

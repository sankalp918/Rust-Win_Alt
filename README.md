# Rust-Win_Alt

Fast, safe Rust replacements for slow built-in Windows tools. Two small desktop tools for Windows (they also run on Linux), written in
Rust from scratch:

- **Task Manager** (`rust-task-manager.exe`): live process list, End task with
  identity checks, performance charts.
- **Explorer** (`rust-explorer.exe`): a file manager with a breadcrumb bar,
  sortable list, copy/move with progress, Recycle Bin delete, rename, new
  folder, properties.

Both are ordinary programs. They do not replace the built-in Task Manager or
File Explorer, do not install a service or driver, never touch the registry,
write no files of their own, and contain no network code at all. Every
dependency comes from crates.io and is checked by `cargo audit` in CI.

| | |
|---|---|
| ![task manager](docs/processes.png) | ![explorer](docs/explorer.png) |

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
  shell calls (open, recycle, list drives).

## Layout

| Crate | Purpose |
|---|---|
| `crates/tm-core` | Task manager logic: model, termination policy, sampler thread, history, table view model, chart geometry. Unit tested on any OS. |
| `crates/tm-probe` | Reads the live system via `sysinfo`; native Windows termination. Integration tests run against the real OS. |
| `crates/tm-app` | The task manager `egui` window. |
| `crates/fx-core` | Explorer logic: entry model, name rules, navigation history, sort/filter/selection, calendar maths. Unit tested on any OS. |
| `crates/fx-fs` | Filesystem access: batched listing, copy/move engine, trash, open, drives. Integration and adversarial tests against a temp directory. |
| `crates/fx-app` | The explorer `egui` window. |

## Building

Windows, on Windows:

```
cargo build --release
target\release\rust-task-manager.exe
target\release\rust-explorer.exe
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

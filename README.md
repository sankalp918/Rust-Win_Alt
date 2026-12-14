# rust-task-manager

A small, fast task manager for Windows (and Linux) written in Rust. It is a
normal desktop program: it does not replace the built-in Task Manager, does
not install a service or driver, never touches the registry, and has no
network code at all.

![screenshot](docs/processes.png)

## What it does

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

## Safety design

- **Process identity is PID plus creation time.** Every End task re-reads the
  process right before acting and refuses if the PID now belongs to something else.
- **No elevation.** Runs as a normal user. Processes you cannot end report
  "access denied" instead of asking for administrator rights.
- **No persistence, no telemetry, no updater.** The program writes no files.
- **`unsafe` is forbidden** everywhere except one small Windows module that
  wraps four Win32 calls to end a process through a handle it holds, so the
  PID cannot be reused between the identity check and the termination. All
  other OS access goes through the `sysinfo` crate.
- All dependencies come from crates.io; `cargo audit` runs in CI.

## Layout

| Crate | Purpose |
|---|---|
| `crates/tm-core` | Pure logic: model, termination policy, sampler thread, history, table view model, chart geometry. Fully unit tested on any OS. |
| `crates/tm-probe` | The only crate that reads the live system, via `sysinfo`. Integration tests run against the real OS. |
| `crates/tm-app` | The `egui` desktop shell. |

## Building

Windows, on Windows:

```
cargo build --release
target\release\rust-task-manager.exe
```

Cross-compile for Windows from Linux (needs `gcc-mingw-w64-x86-64`):

```
rustup target add x86_64-pc-windows-gnu
cargo build --release --target x86_64-pc-windows-gnu
```

Tests:

```
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

## Acknowledgements

The layering and the steady-sort idea follow the open-source
[open-task](https://github.com/cinderblock/open-task) project (MIT). No code was
copied; this is a clean-room implementation.

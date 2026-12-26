# Audit of conao3/rust-sa

Base: `fc9a4bebb46b1b847abd8ee5ea7dd859420bf6a0`. Audit only; no source file was changed.

**18 findings: 3 high, 5 medium, 10 low.** Details, evidence and fixes are in `audit.json`.

| ID | Severity | Kind | Finding | Evidence |
| --- | --- | --- | --- | --- |
| F01 | high | bug | Reading a file counts as a change, so an open review refreshes itself forever (`src-tauri/src/server.rs:2251`) | reproduced (server); client loop replayed from compare.$.tsx and sse.ts, not run in a browser |
| F02 | high | bug | A renamed file is shown as a completely new file in the review pane (`src-tauri/src/server.rs:1797`) | reproduced |
| F03 | high | bug | Edits are missed while an ignored file in a watched directory is busy (`src-tauri/src/server.rs:2264`) | reproduced |
| F04 | medium | bug | Changes only in .git never refresh the view (`src-tauri/src/server.rs:2196`) | reproduced |
| F05 | medium | bug | log.showSignature corrupts the diff of a signed commit (`src-tauri/src/server.rs:1139`) | reproduced with a stub gpg.program |
| F06 | medium | security | The server accepts any Host header (`src-tauri/src/server.rs:2094`) | Host acceptance reproduced; the DNS rebinding attack is inferred |
| F07 | medium | bug | A repo parameter that points at a subdirectory gives wrong results (`src-tauri/src/server.rs:1582`) | reproduced |
| F08 | medium | bug | Ignore rules are loaded once per server run (`src-tauri/src/server.rs:2233`) | reproduced |
| F09 | low | bug | Two or more conflicted files share one row count (`src-tauri/src/server.rs:1245`) | reproduced |
| F10 | low | build | The crate is rebuilt by every headless cargo command when src-tauri/dist is missing (`src-tauri/build.rs:36`) | measured |
| F11 | low | bug | A failed watcher stays cached (`src-tauri/src/server.rs:2048`) | by reading |
| F12 | low | bug | A shared search link waits 2.5 s on reviews with more than 20 files (`frontend/src/components/diff-view.tsx:219`) | by reading |
| F13 | low | resource | The highlight cache never shrinks (`frontend/src/lib/highlight.ts:88`) | by reading |
| F14 | low | resource | Desktop event subscriptions are never cancelled (`src-tauri/src/main.rs:69`) | by reading; the desktop app was not run |
| F15 | low | dead-code | initialPatches and initialPatch are never supplied (`frontend/src/components/diff-view.tsx:64`) | grep |
| F16 | low | dead-code | spec_to_diff_args and base_diff_extras exist only for tests (`src-tauri/src/server.rs:1817`) | grep |
| F17 | low | redundant-code | Small duplicates (`src-tauri/src/server.rs:2337`) | grep and reading |
| F18 | low | redundant-test | split_count_never_exceeds_unified proves nothing the exact tests do not (`src-tauri/src/server.rs:2575`) | by reading |

## Fix first

1. **F01**: an open review of a changed worktree refreshes about every two seconds with no edits. One watcher option fixes it. Do F04 with it.
2. **F02**: renames are reviewed as whole new files, although the file list shows the right counts.
3. **F03**: a busy ignored log file hides real edits.

## Tests

| Suite | Tests | Runs | Median | Failures |
| --- | --- | --- | --- | --- |
| rust-desktop | 40 | 10 | 3.112 s | 0 |
| rust-headless | 40 | 10 | 2.132 s | 0 |
| frontend-vitest | 29 | 10 | 2.51 s | 0 |

## Checked and not counted

- Review comments disappear from the list after the diff changes. The README documents that comments are scoped by diff content, so this is not counted as a bug.
- No unnecessary sleep was found. The two short polling sleeps in tests/server.rs belong to the browser opener test: one is inside the stub child process, the other is a bounded wait for its output file.
- No vacuous test and no flake was found in 10 repetitions of each suite.

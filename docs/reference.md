# sa Reference

Stack, repository layout, routes, backend API, development, benchmark harness, and design choices. See [README.md](../README.md) for quick start.

## Stack

- **Backend** (`src-tauri/`): Rust, axum, async-graphql, Tauri 2.
  Shells out to `git` for diff / log / show / ls-tree / for-each-ref;
  serves the embedded SPA, GraphQL at `/api/graphql`, and SSE at `/api/events`.
  Per-repo file watcher via notify, filtered through the
  `ignore` crate so nested `.gitignore` and global excludes are honored.
  Preferences persist to `~/.config/sa/config.toml`.
- **Frontend** (`frontend/`): TanStack Start (React 19) on Vite +
  Rolldown. React Compiler, TanStack Router / Form / Hotkeys, Apollo
  Client 4, react-aria-components, Tailwind v4. Diff rendering via
  `@pierre/diffs`, file tree via `@pierre/trees`, syntax highlighting
  via Shiki.
- **Tooling**: oxlint, oxfmt, knip, tsc (via `make lint`); cargo-watch
  for backend auto-reload; treefmt + nixfmt / rustfmt / prettier; flake
  devShell.

## Layout

```
src-tauri/      Rust backend (axum + GraphQL + git CLI)
  src/main.rs        CLI entry and Tauri shell (executable: sa)
  src/cli.rs         CLI grammar (clap) and output formats
  src/server.rs      axum + GraphQL backend (also reachable via `sa server start-server`)
frontend/       TanStack Start frontend
  src/routes/   __root, /, /browse, /compare/$, /graph, /preference, /design, /health
  src/components, src/lib
Makefile        Orchestrates src-tauri + frontend
flake.nix       Nix devShell (rust, node, pnpm, cargo-tauri, cargo-watch)
```

## Routes

- `/`: landing. Repo input + folder picker (fuzzy filter; click the
  `GIT` badge on any row to open it directly); recents list with
  per-row trash.
- `/browse?repo=<abs>&path=<rel>&rev=<ref>`: repo browser. Closed
  tree on first paint; clicking a file fetches its content from
  `/api/blob` and renders it with Shiki. Blob & highlight are cached
  by URL/path so revisits are instant, and the refresh button drops the
  cache. `rev` defaults to `HEAD`.

  ![Repository browser showing a TypeScript file next to the file tree](images/browse.png)

- `/compare/$spec?repo=<abs>&w=1`: diff reviewer. `spec` accepts any
  git rev (`HEAD`, `main`, `v1.0`, `feature/foo`), a two-dot range
  (`main..feature`), or three-dot (`HEAD~3...HEAD`). The pseudos
  `working` and `staging` resolve to `git diff HEAD` and
  `git diff --cached HEAD`, and can also participate in ranges
  (`<commit>..working`, `<commit>..staging`, `staging..working`, …).
  Before the first commit, `working` shows staged, unstaged, and untracked
  changes, and `staging` shows only the index. Merge commits show first-parent
  diff. `?w=1` adds `-w` to ignore whitespace. Toggle layout (unified/split)
  and whitespace from the gear menu in the top bar.
- `/graph?repo=<abs>`: commit log + range picker.
  - Sticky `COMMITS` header, infinite scroll for older history.
  - `WORKING` / `STAGING` pseudo-rows pinned at the top, branches and
    tags as collapsible sections (with a fuzzy filter when there are
    more than a handful).
  - **click** sets base, **Ctrl/Cmd + click** sets head,
    **drag across rows** picks `base..head` in one gesture (with the
    intermediate commits tinted), **double-click** opens that commit's
    diff in `/compare`.

  ![Commit graph with one commit selected and its diff beside the history](images/graph.png)

- `/preference`: settings. Theme (light/dark) is persisted to
  `~/.config/sa/config.toml`; display options (layout, density,
  pane widths) live in localStorage.
- `/design`: design tokens & palette reference.

## Backend API

```
POST /api/graphql      schema in frontend/schema.graphql
GET  /api/diff         ?rev=&path=&repo=[&w=1]   text/x-diff, gzip
                       ?patch=<id>[&path=]       a patch given with --patch
GET  /api/blob         ?rev=&path=&repo=         text/plain, gzip
GET  /api/events       ?repo=                     SSE; per-repo, gitignore-aware
```

The server listens on 127.0.0.1 only. `/api/*` rejects requests whose `Host` is
not `127.0.0.1`, `localhost`, a `*.localhost` name, or the host of
`PORTLESS_URL`. `/api/graphql` also rejects requests that a browser marks as
cross-site, except from the `sa.localhost` dev frontend.

`?repo=<absolute-path>` is required on every URL that touches a
repository. There is no implicit default. When specified, `path` is a literal
repository-relative file path, not a Git pathspec. The UI/API list UTF-8 paths
only; a path with another encoding is omitted without hiding neighboring files.
Text patches containing non-UTF-8 bytes still load, with replacement characters
where needed for display.

## Development

For working on rust-sa itself (auto-rebuild backend, vite HMR for
frontend). Requires Nix with flakes (provides rust, node 26, pnpm 12,
cargo-tauri, cargo-watch). Otherwise install those tools manually.

```bash
# enter devShell
direnv allow   # or: nix develop

# install frontend deps
cd frontend && pnpm install

# run backend (axum via portless, auto-restart on .rs edits)
make -C src-tauri dev

# run frontend (vite dev via portless proxy at https://sa.localhost)
make -C frontend dev
```

`devo session start-session` wires both processes as a tmux session named `rust-sa`.

## Bench harness

`bench/fullbench.sh` prepares the four review fixtures and starts either
`sa` or `difit` for first-paint measurement tools:

```bash
make dist
cargo build --release --no-default-features --manifest-path src-tauri/Cargo.toml --bin sa --target-dir src-tauri/target/headless

bench/fullbench.sh prepare
bench/fullbench.sh matrix
bench/fullbench.sh serve sa small 7771
bench/fullbench.sh serve difit small 7772
```

Fixtures:

- `small`: this repository, `HEAD~1..HEAD`
- `medium`: a real repository tag range (`MEDIUM_REPO_URL`, `MEDIUM_BASE`, `MEDIUM_HEAD`)
- `large`: generated 1,000-file / 50,000-line addition (`LARGE_FILES`, `LARGE_LINES`)
- `xlarge`: generated large tree with a one-file diff (`XLARGE_FILES`)

`SA_BIN` selects the `sa` binary. `DIFIT_CMD` selects the difit command
and defaults to `npx -y difit@latest`. Fixture data lives under
`.claude-dev/bench` unless `BENCH_WORKDIR` is set.

### Bench results

Latest results are in `bench/results/2026-07-05-fullbench.json`.
The table shows first-paint LCP mean over three warm-cache reloads,
measured from an already-running Chrome foreground tab with no CPU or
network throttling.

| Fixture | `sa` LCP mean | `difit 5.0.6` LCP mean |
| ------- | ------------: | ---------------------: |
| small   |      1,023 ms |                 728 ms |
| medium  |      1,473 ms |                 733 ms |
| large   |      4,180 ms |                 593 ms |
| xlarge  |        831 ms |                 220 ms |

`difit` paints faster on every fixture in this run. The large fixture is
the main remaining paint bottleneck for `sa`. `sa` is ahead on cold start
and resident memory: the headless server reaches HTTP ready in 21.2 ms
(`bench/results/2026-07-04.json`), and post-render RSS is 16.6–17.6 MB
for `sa` vs 79–105 MB for `difit` (large: 17.6 MB vs 105 MB).

## Lint / format

```bash
make lint     # cargo fmt --check + cargo clippy + tsc + oxlint + oxfmt --check + knip
make fmt      # cargo fmt + oxfmt --write
nix fmt       # treefmt (rustfmt + prettier + nixfmt)
```

## Notable design choices

- `/browse` caches blob fetches **and** Shiki highlight output by URL
  and `(theme, language, content)`, so flipping between files is
  instant after the first visit. The `loading…` indicator is deferred
  200 ms: cache hits never get to show it, only cold fetches do.
- `ignore` crate is used in the watcher so SSE only fires for paths the
  target repo actually cares about (nested `.gitignore`, `info/exclude`,
  global excludes via `core.excludesFile`). Directory-level notify
  events are skipped to suppress spurious refreshes when generated
  files inside ignored directories churn.
- The watcher also reports commits, branch updates and staging. It compares HEAD,
  the refs and the staged content, so an index refresh alone reports nothing.
- Watcher events are coalesced into 2 s windows and the frontend additionally
  debounces SSE (1.5 s) plus compares the file-list signature before
  flipping any `live` UI, so background dev servers (e.g. Next.js
  rebuilding `.next/`) never flicker the diff view.
- React Compiler handles memoisation; `useMemo` / `useCallback` are
  avoided in application code.
- Comments are stored as JSON under `~/.config/sa/comments/`, scoped by
  repository and diff content; the model carries `startLineNumber` /
  `endLineNumber` so multi-line ranges round-trip.
- Theme (`config.toml`), recents (`recents.json`), and comments go to
  disk under `~/.config/sa/`; ephemeral display state (mode, density,
  pane widths, section open/closed) and viewed state stay in
  localStorage to avoid filesystem chatter.

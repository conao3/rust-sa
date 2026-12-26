<p align="center"><img src="docs/assets/banner.png" alt="sa: Review git diffs and browse commit history on your own machine, with no upload" width="880"></p>

<p align="center"><strong>Review git diffs and browse commit history on your own machine, with no upload</strong></p>

<p align="center"><a href="https://github.com/conao3/rust-sa/actions/workflows/ci.yml"><img src="https://github.com/conao3/rust-sa/actions/workflows/ci.yml/badge.svg?branch=master" alt="CI"></a> <a href="https://github.com/conao3/rust-sa/releases"><img src="https://img.shields.io/github/v/tag/conao3/rust-sa" alt="Latest tag"></a> <a href="https://github.com/conao3/rust-sa/stargazers"><img src="https://img.shields.io/github/stars/conao3/rust-sa?style=flat" alt="GitHub stars"></a></p>

<p align="center"><a href="#install--run">Install &amp; run</a> | <a href="#development">Development</a> | <a href="#license">License</a></p>

<h1>sa</h1>

Local git diff & repo reviewer. Browse a working tree, walk the commit
graph, and review diffs (file-tree, viewed state, inline comments,
vim-flavoured keybindings), all from your own machine, no upload.

Crate name: `conao3-sa`. Executable: `sa`.

The name `sa` comes from the Japanese word 差 (*sa*, difference), reflecting its focus on viewing diffs.

## Status

Early development. The codebase is intentionally small and the API
surfaces are not stable.

## Install & run

`conao3-sa` is published on crates.io
([crates.io/crates/conao3-sa](https://crates.io/crates/conao3-sa)).

### Prerequisites

- Rust toolchain (1.95+): install via [rustup](https://rustup.rs/) or
  the Nix devShell (`nix develop`).
- A `git` binary on `PATH` (the backend shells out to it).
- For the Tauri shell on Linux: `webkit2gtk-4.1`, `libsoup-3`,
  `gtk3` (see the Tauri docs for your distro).

### Option A: install from crates.io

```bash
cargo install conao3-sa
```

One executable lands in `~/.cargo/bin`:

| Command                              | What it does                                                                      |
| ------------------------------------ | --------------------------------------------------------------------------------- |
| `sa desktop start-app`               | Tauri desktop shell with the embedded SPA in a WebView.                           |
| `sa diff open-review --spec <spec>`  | Headless backend, browser open at `/compare/<spec>?repo=<cwd repo>`.              |
| `sa diff open-review --patch <diff>` | Headless backend, browser open at `/compare/stdin?patch=<id>` for a unified diff. |
| `sa server start-server`             | Headless backend with `/api/*` and embedded SPA static serving.                   |
| `sa schema get-graphql-schema`       | GraphQL SDL of the backend.                                                       |

`sa` without arguments starts the desktop shell, which is how OS
launchers (`.app`, `.desktop`) start the bundle.

The published crate **bundles a pre-built SPA**, so `sa` works out of
the box without a Node/pnpm toolchain on the host.

### Option B: install from source

```bash
git clone https://github.com/conao3/rust-sa
cd rust-sa
direnv allow   # or: nix develop      # gives you rust, node, pnpm, cargo-tauri

make dist                              # build the SPA into src-tauri/dist
cargo install --path src-tauri --bin sa
```

`make dist` runs `pnpm build` and copies `frontend/.output/public` into
`src-tauri/dist`, which is the path Tauri reads as `frontendDist`.

### Producing a platform bundle

```bash
make ship      # cargo tauri build --no-bundle      → target/release/sa
make bundle    # cargo tauri build (full bundle)    → .deb / .AppImage / .rpm etc.
```

Bundling needs the usual platform tooling (`linuxdeploy`/`fpm` on Linux,
Xcode on macOS, MSVC + WiX on Windows); cargo-tauri provisions most of
it on first run.

### Launching

`sa` takes its input in the AWS CLI grammar:
`sa [global options] <command> <subcommand> [--parameter value ...]`.

```bash
# Desktop UI. The WebView loads the embedded SPA and talks to the
# backend over Tauri IPC.
sa desktop start-app

# CLI diff review for the current git repository. The backend binds to
# 127.0.0.1 on a dynamic port and opens the system browser.
sa diff open-review --spec HEAD~3...HEAD
sa diff open-review --spec working
sa diff open-review --spec staging
git diff | sa diff open-review --patch file:///dev/stdin
sa diff open-review --spec working --no-open --port 7777
sa diff open-review --spec main...HEAD --ignore-whitespace

# Headless backend with embedded SPA static serving.
sa server start-server
sa server start-server --port 7777
sa server start-server | jq -r .GraphqlUrl

# GraphQL SDL (frontend/schema.graphql is generated with this).
sa --output text schema get-graphql-schema
```

![Diff review of a feature branch with a file tree, viewed marks and an inline comment](images/diff.png)

The screenshots show a sample repository with made-up data, in the light theme.

Parameters:

- `--spec <string>`: any git rev, range, or the pseudos `working` /
  `staging` (see `/compare/$spec` below).
- `--patch <string>`: a unified diff. `file:///dev/stdin` reads it from
  stdin. `--spec` and `--patch` are mutually exclusive.
- `--ignore-whitespace`: start a Git review with whitespace-only changes hidden.
  This applies to `--spec`, not to an already-generated `--patch`.
- `--port <integer>`: binds the headless server to a specific localhost
  port. When `--port` and `PORT` are both unset, the OS assigns a dynamic
  port. An invalid `PORT` is reported on stderr and ignored.
- `--open` / `--no-open`: launch the system browser for the review URL
  (default `--open`).

Common rules:

- Global options: `--output json|text|table` (default `json`),
  `--debug` (argv and parsed parameters to stderr), `--version`.
- `help` works at every level: `sa help`, `sa diff help`,
  `sa diff open-review help`.
- A value starting with `file://` is read from that file.
- Output keys are PascalCase. `server start-server` prints `BaseUrl`,
  `GraphqlUrl`, `DiffUrl`, `BlobUrl`, `EventsUrl` once the port is bound;
  `diff open-review` adds `ReviewUrl` and `BrowserOpened`. `PORTLESS_URL`
  rewrites `BaseUrl` and the API URLs for portless-based dev sessions.
- Exit codes: `0` success, `252` command syntax or parameter error, `254`
  error on the target side (not a git repository), `255` any other
  failure (port already in use).

The first time you launch the desktop UI, you'll be on `/`. Point it
at any local repo via the folder picker and you'll land in `/browse`.
From there `graph` / `diff` are linked in the top bar. The headless
server serves the SPA with deep-link fallback, so `/compare/<spec>` and
other client routes can be reloaded directly.

### Preferences

Theme is persisted to `~/.config/sa/config.toml` and recent
repositories to `~/.config/sa/recents.json`. Review comments are
persisted as JSON under `~/.config/sa/comments/`, scoped by repository
and diff content. Layout, density, pane widths, and viewed state live
in browser `localStorage`.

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

## Release

```bash
gh workflow run release.yml --ref master -f version_bump=patch
```

The `Release` workflow bumps the version in `src-tauri/Cargo.toml`, builds the SPA and verifies the crate, pushes the version commit and the `v<version>` tag, publishes `conao3-sa` to crates.io with trusted publishing, builds the headless linux-x86_64 `sa` binary, and creates the GitHub Release with it. Choose `minor` or `major` for a larger bump.

## License

Apache-2.0

<p align="center"><img src="docs/assets/banner.png" alt="sa: Review git diffs and browse commit history on your own machine, with no upload" width="880"></p>
<p align="center"><strong>Review git diffs and browse commit history on your own machine, with no upload</strong></p>
<p align="center"><a href="https://github.com/conao3/rust-sa/actions/workflows/ci.yml"><img src="https://github.com/conao3/rust-sa/actions/workflows/ci.yml/badge.svg?branch=master" alt="CI"></a> <a href="https://github.com/conao3/rust-sa/releases"><img src="https://img.shields.io/github/v/tag/conao3/rust-sa" alt="Latest tag"></a> <a href="https://github.com/conao3/rust-sa/stargazers"><img src="https://img.shields.io/github/stars/conao3/rust-sa?style=flat" alt="GitHub stars"></a></p>
<p align="center"><a href="#quick-start">Quick start</a> | <a href="#commands">Commands</a> | <a href="#documentation">Documentation</a> | <a href="#license">License</a></p>
<h1>sa</h1>

Reviewing multi-file git changes in a terminal pager makes it hard to track which files you have checked, jump across the commit graph, or keep inline notes while reading a diff. `sa` brings a desktop and browser review interface directly to your local repository by shelling out to `git` on your machine, keeping every commit and patch local.

Built with Tauri 2, a Rust backend, and an embedded TanStack SPA, `sa` opens your working tree, staging area, commit ranges, or piped patches in seconds.

## Quick start

Install the `conao3-sa` crate (v0.2.3) from crates.io. The published crate bundles the pre-built SPA, so only a Rust toolchain is needed. Note that the plain `sa` crate on crates.io is an unrelated package.

```bash
cargo install conao3-sa
```

To build and install from source:

```bash
make dist && cargo install --path src-tauri --bin sa
```

Launch the desktop app inside any git repository, or open a diff review directly:

```bash
# Open the desktop repository browser and diff viewer
sa

# Review unstaged working tree changes
sa diff open-review --spec working

# Review a commit range
sa diff open-review --spec HEAD~3..HEAD

# Pipe a diff from stdin
git diff | sa diff open-review --patch file:///dev/stdin
```

## Example workflow

```text
git diff --cached | sa diff open-review --patch file:///dev/stdin
  -> Launches local review UI with file tree, viewed-file checkboxes,
     inline comments, and vim-style keyboard navigation (j/k, n/p)
```

For headless environments or remote machines, start the HTTP server without opening a window:

```bash
sa diff open-review --spec staging --no-open --port 8080
```

## Commands

| Command | Purpose |
| --- | --- |
| `sa` / `sa desktop start-app` | Launch the Tauri desktop app for the current repository |
| `sa diff open-review --spec <spec\|working\|staging>` | Open a diff review for a revision spec, working tree, or staging area |
| `sa diff open-review --patch <diff>` | Open a review from a patch file or `file:///dev/stdin` |
| `sa server start-server [--port N]` | Run the local review server on an optional port |
| `sa schema get-graphql-schema` | Print the backend GraphQL schema |

Common flags for `sa diff open-review`:

- `--no-open --port N`: serve the review UI on a fixed port without launching a browser or window.
- `--ignore-whitespace`: hide whitespace-only changes in the diff view.

## Capabilities

- **Repository browsing**: inspect the working tree and walk the commit graph locally.
- **Structured diff review**: navigate changes through a file tree, mark files as viewed, and attach inline comments.
- **Keyboard navigation**: move across hunks, files, and views with vim-style keybindings.
- **Local execution**: shells out directly to your local `git` binary with zero external uploads.

## Documentation

See [docs/reference.md](docs/reference.md) for full CLI flags, GraphQL schema details, keyboard shortcuts, and configuration options.

## License

Licensed under the [Apache-2.0](LICENSE) license. Copyright (c) conao3.

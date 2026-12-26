# CI execution time

Step times come from the GitHub API and exclude queue time. Local times were measured on a 4 vCPU VM; each local value is a single run unless noted, so treat it as indicative.

**5 wins.** Concurrency groups and `timeout-minutes` are already set in both workflows, and nothing uses `--max-jobs 1`.

## 1. Every pull request runs CI twice

`ci.yml` triggers on `push` (all branches) and `pull_request`. The two events fall into different concurrency groups, so both run in full on the same commit.

| Commit | push run (both jobs) | pull_request run (both jobs) |
| --- | --- | --- |
| fc9a4be | 295 s | 319 s |
| 677060c | 111 s | 100 s |
| 7215b99 | 112 s | 107 s |
| 66a54c3 | 104 s | 150 s |
| 00b58ff | 99 s | 92 s |
| 0ea4729 | 98 s | 99 s |

Fix: limit `push` to `master`. **Saves 98 to 295 runner-seconds per pull request commit.** Runner time, not the wait for one run. Branches without a pull request would no longer get CI.

## 2. Debug info and incremental files make the cargo cache large

The Backend job spends 52 to 82 s restoring the cache and 39 to 54 s saving a new one (runs 51730491753, 51720739266, 51720733366). The caches API is not readable from this session, so the real cache size is unknown.

Local replay of the CI cargo steps from an empty target directory, default profile against `CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0`:

| | Default | Lean |
| --- | --- | --- |
| check + test + headless test | 165.8 s | 123.4 s |
| target directory | 5996 MB | 2232 MB |
| zstd archive | 1329 MB | 528 MB |
| unpack | 10.9 s | 3.1 s |

**Saves about 42 s on a run with a new lockfile (local), plus roughly 60% of the archive to move on every run.** Test panics lose line numbers in backtraces; the panic location itself stays.

## 3. The release `check` job installs Tauri libraries it does not use

The job runs `cargo metadata`, `cargo update --workspace`, the frontend build, and `cargo publish --no-verify --dry-run`. None of them compiles the crate ("Verify crate" took 1 s). **Saves 26 s on the release critical path** (run 49979729772).

## 4. The release builds the SPA three times

`check`, `publish` and `build-headless` each set up pnpm and build the same SPA. In run 49979729772, setup and build took 21 s in `build-headless` and 19 s in `publish`. Uploading `src-tauri/dist` once from `check` **saves about 19 s on the critical path and about 36 runner-seconds**, after an assumed 2 s per download.

## 5. The schema check rebuilds the desktop binary

`make -C src-tauri schema` takes 8 to 12 s in CI when the lockfile is new. The headless binary was just built by the previous step and prints the same SDL (compared with `frontend/schema.graphql`: identical). Local medians of 3 runs: 2.42 s with the default features, 1.31 s with `--no-default-features`. **Saves 1.1 s locally; the CI saving should be larger but was not measured.**

## Noted, not counted

- The cargo cache key does not contain `rust-toolchain.toml`. A toolchain bump with an unchanged lockfile would hit the old key, rebuild everything (166 s of cargo steps in run 51730491753 against 13 s in 50813523177) and never save the result. It has not happened in the runs inspected. Adding the file to the key prevents it.
- `build-headless` compiles without a cache (103 s). Releases are rare, and unused caches are evicted, so a cache would rarely hit.
- F10 in `audit.json` rebuilds the crate in each headless step, about 1.3 s locally.

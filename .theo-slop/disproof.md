# Disproof of the Stage 1 audit of conao3/rust-sa

Base: `fc9a4bebb46b1b847abd8ee5ea7dd859420bf6a0`. Stage 1: `9af738915fb9e5b8cc1ac347081af29745477913`. No source file was changed.

**26 items checked: 18 survived, 5 disproved, 3 vetoed.** The items are the 18 findings of `audit.json`, the 5 CI wins (CI1 to CI5) and the 3 performance candidates (T1 to T3).

The headless suite passes on the base commit (40 tests). The desktop build could not be run on this VM, because webkit2gtk is missing.

| ID | Verdict | Severity | Item |
| --- | --- | --- | --- |
| F01 | survived | medium | Reading a file counts as a change, so an open review refreshes itself forever |
| F02 | survived | high | A renamed file is shown as a completely new file in the review pane |
| F03 | survived | high | Edits are missed while an ignored file in a watched directory is busy |
| F04 | survived | medium | Changes only in .git never refresh the view |
| F05 | survived | medium | log.showSignature corrupts the diff of a signed commit |
| F06 | survived | medium | The server accepts any Host header |
| F07 | survived | low | A repo parameter that points at a subdirectory gives wrong results |
| F08 | survived | low | Ignore rules are loaded once per server run |
| F09 | survived | low | Two or more conflicted files share one row count |
| F10 | vetoed | none | The crate is rebuilt by every headless cargo command when src-tauri/dist is missing |
| F11 | survived | low | A failed watcher stays cached |
| F12 | survived | low | A shared search link waits 2.5 s on reviews with more than 20 files |
| F13 | disproved | none | The highlight cache never shrinks |
| F14 | vetoed | none | Desktop event subscriptions are never cancelled |
| F15 | survived | low | initialPatches and initialPatch are never supplied |
| F16 | vetoed | none | spec_to_diff_args and base_diff_extras exist only for tests |
| F17 | disproved | none | Small duplicates |
| F18 | disproved | none | split_count_never_exceeds_unified proves nothing the exact tests do not |
| CI1 | survived | medium | Every pull request runs CI twice |
| CI2 | survived | medium | Debug info and incremental files make the cargo cache large |
| CI3 | survived | low | The release check job installs unused Tauri libraries |
| CI4 | survived | low | The release builds the SPA three times |
| CI5 | disproved | none | The schema check rebuilds the desktop binary |
| T1 | survived | medium | One request per file in a git review |
| T2 | survived | medium | The whole patch is parsed again for each file |
| T3 | disproved | none | One git process per blob |

## Missed by Stage 1

**The tree query returns an empty list with git 2.43.0** (`src-tauri/src/server.rs:617`). git ls-tree -r --name-only -z --end-of-options HEAD -- treats the trailing "--" as a path filter. With git 2.43.0 it prints nothing and exits 0; without "--" it lists the files. The tree query returned [] for the root of a repository with committed files, so /browse has no file list. Fix: Drop the trailing "--" and add a test with a committed file. Found while checking F07. Not a Stage 1 finding and not counted. Only git 2.43.0 was tested.

## Victim-Sleep Veto Rule

The thread names the Victim-Sleep Veto Rule without defining it. It was read as: reject any gain that comes only from shortening or removing a deliberate wait. No item was vetoed on that ground, so no verdict depends on this reading. F12 is not such a gain: the initial state already loads all patches when a query is set, so the wait was never meant to apply there; the 2 s watch window, the 1.5 s debounce and the 2.5 s deferral stay.

## Survived

### F01: Reading a file counts as a change, so an open review refreshes itself forever

- Check: reproduced
- Evidence: A plain read emitted an event 2 of 2 times and files(working) 4 of 4 times; the idle control gave 0. A replay of the client loop ran 9 refreshes in 20 s with no edits. rev HEAD does not loop (0 of 2).
- Correction or limit: Impact corrected: the page does not visibly refresh. refreshFiles compares fileSig and only bumps refreshKey when it changed, as the README documents. The cost is an endless files query (several git processes) while a working review with a modified file is open.
- Constraint on the fix: Limit the watcher to EventKindMask::CORE. Land F04 with it.

### F02: A renamed file is shown as a completely new file in the review pane

- Check: reproduced
- Evidence: files reports renamed +1/-1 with 9 visible rows; /api/diff?path=new.txt returns "new file mode" with 40 added lines; the base blob for the new path is empty with status 200. The whole diff does contain "rename from".
- Constraint on the fix: FileEntry is a GraphQL output type: add the old path as a new nullable field only.

### F03: Edits are missed while an ignored file in a watched directory is busy

- Check: reproduced
- Evidence: Without noise 2 of 2 edits were seen. With an ignored log written 400 times per second 1 of 4 was seen; after the noise 2 of 2.
- Correction or limit: Worse than claimed: 20 writes per second already lost 2 of 4 edits, because each write costs several events and the budget is 64 per 2 s window. Nothing is logged.
- Constraint on the fix: Keep the per-window bound on ignore matching; it protects the CPU on purpose.

### F04: Changes only in .git never refresh the view

- Check: reproduced
- Evidence: Moving HEAD to a branch with the same tree, committing staged work and reset --soft each produced 0 events.
- Correction or limit: Evidence corrected: "an empty commit produced 0 events" did not reproduce here (1 event in 2 of 2). git add also gave 1 event. The likely source is git opening worktree files, which is the F01 defect, so fixing F01 alone makes F04 worse.
- Constraint on the fix: The two fixes must land together, and backend git calls that refresh the index must not trigger a loop.

### F05: log.showSignature corrupts the diff of a signed commit

- Check: reproduced with a stub gpg.program
- Evidence: With log.showSignature=true the diff starts with "gpg: Good signature" and additions is 0; with false it is 1.
- Correction or limit: The comment hash claim was confirmed by reading only: hash_diff runs the same show arguments.
- Constraint on the fix: Add --no-show-signature to the show arguments only; git diff does not take it.

### F06: The server accepts any Host header

- Check: reproduced in Chromium for the state after a rebind
- Evidence: Host evil.example with a matching Origin got 200 from graphql and diff. Chromium with evil.example mapped to 127.0.0.1 loaded the page and read /api/graphql as same-origin. The control with Sec-Fetch-Site: cross-site got 403.
- Correction or limit: The DNS rebinding step itself was not run. The attacker also needs the port, which is dynamic by default.
- Constraint on the fix: Allow 127.0.0.1, localhost and the documented portless names, or the dev setup breaks.

### F07: A repo parameter that points at a subdirectory gives wrong results

- Check: reproduced
- Evidence: With repo=<root>/d the untracked file is listed as un.txt while the tracked one is d/a.txt, and the per-file diff of d/a.txt is empty (107 bytes from the root).
- Correction or limit: Part of the evidence is void: tree returns [] for the repository root too, see MISSED-1. The UI and CLI normalise the path, so only typed URLs and API callers are affected.
- Constraint on the fix: Resolve to the top level. Do not start rejecting paths that work today.

### F08: Ignore rules are loaded once per server run

- Check: reproduced
- Evidence: After *.tmp was added to .gitignore, new .tmp files still emitted an event 2 of 2 times, while git check-ignore matches them.
- Correction or limit: Severity lowered: the effect is one extra files query. The reverse case, a rule being removed, was not tested.
- Constraint on the fix: Reload outside the notify callback.

### F09: Two or more conflicted files share one row count

- Check: reproduced
- Evidence: For staging..working with two conflicts, a.txt has 14 visible rows and b.txt has 0. The working review is correct (7 and 7).
- Constraint on the fix: Also check the hunk header parser: combined hunks start with "@@@" and list two old ranges.

### F11: A failed watcher stays cached

- Check: reproduced
- Evidence: With the inotify instance limit at 0 in a user namespace the watcher failed. After raising the limit, the same repository still got 0 events and a new one got 1.
- Correction or limit: Upgraded from by reading to reproduced.
- Constraint on the fix: watcher_for is public: keep its signature.

### F12: A shared search link waits 2.5 s on reviews with more than 20 files

- Check: reproduced in jsdom
- Evidence: 25 files with a query in the URL: the counter shows 1 / 20 up to 2.2 s and 1 / 25 at 2.8 s. The first render does request all 25 patches, but the mount effect cancels the last 5 and requests them again later.
- Correction or limit: The 2.5 s timer itself is a deliberate deferral and must stay for reviews without a query.
- Constraint on the fix: Do not reset loadAllPatches while a query is set.

### F15: initialPatches and initialPatch are never supplied

- Check: verified by removal
- Evidence: No caller passes the props. Removing both props, the initial parameter and skipNextFetch in a copy: tsc passes and vitest passes 29 of 29.
- Constraint on the fix: Private frontend code, no public API.

### CI1: Every pull request runs CI twice

- Check: verified with the Actions API
- Evidence: Commits fc9a4be, 677060c, 7215b99, 66a54c3, 00b58ff and 0ea4729 each have a push run and a pull_request run.
- Correction or limit: Saves runner time, not waiting time. Branches without a pull request lose CI; run 51984276676 on codex/theo-fleet-rust-sa is such a case.
- Constraint on the fix: Owner decision on that trade-off before it is applied.

### CI2: Debug info and incremental files make the cargo cache large

- Check: verified (headless only)
- Evidence: Clean headless test build, both at 2 jobs side by side: 149.7 to 121.9 CPU seconds, target 1782 to 664 MB, gzip archive 508 to 208 MB. Cache restore and save took 52 and 54 s in run 51730491753, 82 and 50 s in run 51720739266.
- Correction or limit: The desktop build could not be repeated here, and the CI saving is not measured.
- Constraint on the fix: Set the variables in ci.yml only, not in Cargo.toml, and change the cache key in the same commit. The key holds only the Cargo.lock hash and an exact hit is not saved again, so without a new key every run would rebuild the dependencies.

### CI3: The release check job installs unused Tauri libraries

- Check: verified
- Evidence: The step took 26 s in run 49979729772. cargo publish --no-verify --dry-run succeeds on this VM, which has no webkit2gtk. No other step of the job compiles the crate.
- Constraint on the fix: Remove it from the check job only; ci.yml still needs it.

### CI4: The release builds the SPA three times

- Check: baseline verified, saving estimated
- Evidence: Setup and SPA build took 21 s in build-headless and 19 s in publish. build-headless is the longer branch before github-release.
- Correction or limit: The saving after an artifact download is an estimate (downloads in that run took 0 and 2 s). Releases are rare.
- Constraint on the fix: Build the artifact from the version commit. Lowest priority of the CI items.

### T1: One request per file in a git review

- Check: benchmarked again
- Evidence: 500 files, 10 interleaved pairs, 6 connections, release build: 863.1 to 28.3 ms, 30.74x, 95% lower bound 28.27x. Byte counts are equal.
- Correction or limit: Narrowed: a commit review also requests two blobs per file. With those included the ratio is 2.22x (lower bound 2.17x). The full gain applies only to working and staging reviews, which request no blobs. Browser time was not measured.
- Constraint on the fix: Keep the first 20 files fast and keep the per-file route, which is public HTTP API. Splitting must handle renames, see F02.

### T2: The whole patch is parsed again for each file

- Check: benchmarked again
- Evidence: 300 files, 10 interleaved pairs: 105.9 to 0.8 ms, 131.96x, 95% lower bound 110.12x. Byte counts are equal.
- Correction or limit: The cost grows with files times patch size. At 300 files the absolute gain is about 0.1 s. Browser time was not measured.
- Constraint on the fix: Can be fixed on the server alone by caching the parsed entries per patch id; that variant was not measured.

## Disproved

### F13: The highlight cache never shrinks

- Check: checked
- Evidence: The promise is kept after clearBlobCache, and 45.8 KB of source gives 456.9 KB of HTML.
- Reason: Documented design: the README says /browse caches highlight output by theme, language and content so that flipping between files is instant. The key is the content, so an entry is never stale. Growth is limited to files the user opened, and no harm was measured.

### F17: Small duplicates

- Check: checked by reading and grep
- Evidence: gitStatusKey is identical in compare.$.tsx and graph.tsx. run_with_port is private and has one caller, which only forwards to it.
- Reason: The duplicates are real but tiny: one four-line helper and one private forwarder, with no wrong behaviour. This is low-signal churn. The third pair, backend_error_to_string, cannot be merged without a new public item, because main.rs is another crate.

### F18: split_count_never_exceeds_unified proves nothing the exact tests do not

- Check: mutation test
- Evidence: A mutant that counts deletion-only groups twice in split mode is killed by split_count_never_exceeds_unified and by no other split test.
- Reason: The claim that it proves nothing beyond the exact tests is false. The runtime is below 0.01 s, so deletion gains nothing. A mutant that drops deletion-only groups survives all five split tests, so the area needs more coverage, not less.

### CI5: The schema check rebuilds the desktop binary

- Check: not verifiable
- Evidence: The step took 12 and 9 s in the two runs checked.
- Reason: The only measured gain is 1.1 s locally. The CI gain was never measured, and the desktop build is not possible on this VM. CI2 and CI4 differ: they remove steps or data that cost tens of seconds in the recorded runs.

### T3: One git process per blob

- Check: by reading
- Evidence: The audit itself calls it an upper bound.
- Reason: It compares two git command lines, not two versions of this program: no batch endpoint exists, and HTTP and client cost are left out. It is a speculative new API, not a verified win.

## Vetoed

### F10: The crate is rebuilt by every headless cargo command when src-tauri/dist is missing

- Check: measured; suggested fix tried and broken
- Evidence: No-op headless build: 1.54 to 1.61 s without dist, 0.19 to 0.21 s with it.
- Reason: The gain exists only for a build with no edits: after touching server.rs it took 1.76 s with dist and 1.59 s without. The suggested fix is harmful: after creating dist and building, the server from the original build.rs serves the new page, while the one from the suggested fix still serves the empty placeholder.
- Constraint on the fix: Keep the current behaviour.

### F14: Desktop event subscriptions are never cancelled

- Check: by reading only
- Evidence: subscribe_events spawns one task per call, and the task ends only when a send fails or the channel closes.
- Reason: Neither the auditor nor this check ran the desktop app (webkit2gtk is missing here), and no cost was measured. An idle task only waits on a broadcast channel. The suggested fix widens the IPC surface with a new command and a changed return type.

### F16: spec_to_diff_args and base_diff_extras exist only for tests

- Check: checked
- Evidence: spec_to_diff_args is a pub fn in the published crate conao3-sa and appears in api-surface.before.txt.
- Reason: Public API protection. Removing it is a breaking change for a gain of a few lines.

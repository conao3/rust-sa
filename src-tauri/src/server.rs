use async_graphql::{EmptySubscription, InputObject, Object, Schema, SimpleObject};
use async_graphql_axum::{GraphQLRequest, GraphQLResponse};
use axum::{
    body::Body,
    extract::{Query as AxumQuery, Request},
    http::{header, HeaderMap, StatusCode, Uri},
    middleware::{from_fn, Next},
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse, Response,
    },
    routing::{get, post},
    Extension, Router,
};
use futures::stream::Stream;
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use ignore::Match;
use notify::{
    event::CreateKind, Config, Event as FsEvent, EventKind, EventKindMask, RecommendedWatcher,
    RecursiveMode, Watcher,
};
use rust_embed::RustEmbed;
use serde::Deserialize;
use std::{
    collections::{HashMap, HashSet},
    convert::Infallible,
    net::{Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    net::TcpListener,
    sync::broadcast,
};
use tokio_stream::{wrappers::BroadcastStream, StreamExt};
use tower_http::{
    compression::CompressionLayer,
    cors::{Any, CorsLayer},
};

#[derive(SimpleObject)]
struct Commit {
    sha: String,
    short: String,
    message: String,
    author: String,
    when: String,
    refs: String,
    parents: Vec<String>,
}

#[derive(SimpleObject)]
struct FileEntry {
    path: String,
    /// Path on the old side of a renamed or copied file.
    old_path: Option<String>,
    status: String,
    additions: i32,
    deletions: i32,
    /// Row count the *unified* viewer will paint (hunk headers + body lines).
    /// Frontend uses this to lock min-height in unified mode so streaming
    /// hunks don't push later files down (CLS=0) without leaving gaps.
    visible_lines: i32,
    /// Row count the *split* viewer will paint. In split mode pierre/diffs
    /// pairs adjacent additions and deletions on the same row so each
    /// change group contributes `max(adds, dels)` rather than `adds + dels`.
    visible_lines_split: i32,
}

#[derive(Clone)]
struct PatchEntry {
    path: String,
    old_path: Option<String>,
    status: String,
    additions: i32,
    deletions: i32,
    bytes: std::ops::Range<usize>,
}

#[derive(SimpleObject)]
struct DirEntry {
    name: String,
    is_dir: bool,
    is_git_repo: bool,
    is_hidden: bool,
}

#[derive(SimpleObject)]
struct DirListing {
    path: String,
    parent: Option<String>,
    entries: Vec<DirEntry>,
}

#[derive(SimpleObject)]
struct GitRef {
    name: String,
    short_sha: String,
    is_current: bool,
}

#[derive(SimpleObject, serde::Serialize, serde::Deserialize, Clone)]
struct ReviewComment {
    id: String,
    path: String,
    side: String,
    start_line_number: i32,
    end_line_number: i32,
    author: String,
    body: String,
    created_at: String,
}

#[derive(InputObject)]
struct ReviewCommentInput {
    path: String,
    side: String,
    start_line_number: i32,
    end_line_number: i32,
    author: String,
    body: String,
}

#[derive(SimpleObject, serde::Serialize, serde::Deserialize, Clone)]
struct RecentEntry {
    repo: String,
    spec: Option<String>,
    visited_at: String,
}

#[derive(SimpleObject, Clone)]
struct RepoCandidate {
    path: String,
    source: String,
}

#[derive(SimpleObject)]
struct RepoValidation {
    ok: bool,
    path: Option<String>,
    message: Option<String>,
}

#[derive(SimpleObject, serde::Serialize, serde::Deserialize, Default, Clone)]
#[serde(default)]
struct Preferences {
    theme: String,
}

/// Serializes read-modify-write cycles on the files under the config directory
/// so concurrent mutations cannot drop each other's changes.
static STORE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Replace `path` in one step so readers never observe a partial file. A
/// symlinked `path` keeps its link and the target is replaced.
fn write_atomic(path: &Path, body: &[u8]) -> std::io::Result<()> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut temp = target.clone().into_os_string();
    temp.push(format!(
        ".{}-{}.tmp",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let temp = PathBuf::from(temp);
    let result = std::fs::write(&temp, body)
        .and_then(|()| match std::fs::metadata(&target) {
            Ok(meta) => std::fs::set_permissions(&temp, meta.permissions()),
            Err(_) => Ok(()),
        })
        .and_then(|()| std::fs::rename(&temp, &target));
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

fn config_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("sa")
        .join("config.toml")
}

fn load_preferences() -> Preferences {
    let path = config_path();
    let raw = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(_) => {
            return Preferences {
                theme: "light".into(),
            };
        }
    };
    let mut prefs: Preferences = toml::from_str(&raw).unwrap_or_default();
    if prefs.theme.is_empty() {
        prefs.theme = "light".into();
    }
    prefs
}

fn save_preferences(prefs: &Preferences) -> std::io::Result<()> {
    let path = config_path();
    let body = toml::to_string_pretty(prefs).map_err(std::io::Error::other)?;
    write_atomic(&path, body.as_bytes())
}

fn comments_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("sa")
        .join("comments")
}

fn recents_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("sa")
        .join("recents.json")
}

fn load_recents() -> std::io::Result<Vec<RecentEntry>> {
    match std::fs::read_to_string(recents_path()) {
        Ok(raw) => serde_json::from_str(&raw).map_err(std::io::Error::other),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

fn save_recents(recents: &[RecentEntry]) -> std::io::Result<()> {
    let path = recents_path();
    let body = serde_json::to_string_pretty(recents).map_err(std::io::Error::other)?;
    write_atomic(&path, body.as_bytes())
}

async fn comment_path(repo: &str, rev: &str, ignore_ws: bool) -> async_graphql::Result<PathBuf> {
    let repo_path = std::fs::canonicalize(repo).unwrap_or_else(|_| PathBuf::from(repo));
    let repo_key = hash_hex(repo_path.to_string_lossy().as_bytes());
    let diff_key = hash_diff(&top_level(repo_path), rev, ignore_ws)
        .await
        .map_err(|e| async_graphql::Error::new(backend_error_text(e)))?;
    Ok(comments_dir()
        .join(repo_key)
        .join(format!("{diff_key}.json")))
}

fn load_comments(path: &Path) -> std::io::Result<Vec<ReviewComment>> {
    match std::fs::read_to_string(path) {
        Ok(raw) => serde_json::from_str(&raw).map_err(std::io::Error::other),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

fn save_comments(path: &Path, comments: &[ReviewComment]) -> std::io::Result<()> {
    let body = serde_json::to_string_pretty(comments).map_err(std::io::Error::other)?;
    write_atomic(path, body.as_bytes())
}

fn now_millis() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

fn new_comment_id(input: &ReviewCommentInput) -> String {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let body = format!(
        "{}\0{}\0{}\0{}\0{}\0{}\0{}",
        input.path,
        input.side,
        input.start_line_number,
        input.end_line_number,
        input.author,
        now_millis(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    );
    format!("c{:x}", hash64(body.as_bytes()))
}

fn hash_hex(bytes: &[u8]) -> String {
    format!("{:016x}", hash64(bytes))
}

fn hash64(bytes: &[u8]) -> u64 {
    let mut hasher = FnvHasher::new();
    hasher.update(bytes);
    hasher.finish()
}

struct FnvHasher {
    hash: u64,
}

impl FnvHasher {
    fn new() -> Self {
        Self {
            hash: 0xcbf29ce484222325,
        }
    }

    fn update(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.hash ^= u64::from(*b);
            self.hash = self.hash.wrapping_mul(0x100000001b3);
        }
    }

    fn finish(self) -> u64 {
        self.hash
    }

    fn finish_hex(self) -> String {
        format!("{:016x}", self.finish())
    }
}

pub struct Query;

#[Object]
impl Query {
    async fn health(&self) -> String {
        "ok".to_string()
    }

    async fn preferences(&self) -> Preferences {
        load_preferences()
    }

    async fn list_dir(&self, path: Option<String>) -> async_graphql::Result<DirListing> {
        let start = path
            .filter(|p| !p.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var("HOME").ok().map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("/"));
        let start = start.canonicalize().map_err(|e| {
            async_graphql::Error::new(format!("canonicalize {}: {e}", start.display()))
        })?;
        if !start.is_dir() {
            return Err(async_graphql::Error::new(format!(
                "not a directory: {}",
                start.display()
            )));
        }
        let mut entries: Vec<DirEntry> = std::fs::read_dir(&start)
            .map_err(|e| async_graphql::Error::new(format!("read_dir {}: {e}", start.display())))?
            .filter_map(|res| res.ok())
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                let ft = e.file_type().ok()?;
                let is_dir = ft.is_dir()
                    || (ft.is_symlink()
                        && std::fs::metadata(e.path())
                            .map(|m| m.is_dir())
                            .unwrap_or(false));
                let is_git_repo = is_dir && e.path().join(".git").exists();
                let is_hidden = name.starts_with('.');
                Some(DirEntry {
                    name,
                    is_dir,
                    is_git_repo,
                    is_hidden,
                })
            })
            .collect();
        entries.sort_by(|a, b| match (a.is_dir, b.is_dir) {
            (true, false) => std::cmp::Ordering::Less,
            (false, true) => std::cmp::Ordering::Greater,
            _ => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
        });
        let parent = start.parent().map(|p| p.to_string_lossy().into_owned());
        Ok(DirListing {
            path: start.to_string_lossy().into_owned(),
            parent,
            entries,
        })
    }

    async fn validate_repo(&self, repo: String) -> RepoValidation {
        match resolve_repo(&repo).await {
            Ok(path) => RepoValidation {
                ok: true,
                path: Some(path),
                message: None,
            },
            Err(message) => RepoValidation {
                ok: false,
                path: None,
                message: Some(message),
            },
        }
    }

    async fn recents(&self) -> async_graphql::Result<Vec<RecentEntry>> {
        load_recents().map_err(|e| async_graphql::Error::new(format!("load recents: {e}")))
    }

    async fn repo_candidates(
        &self,
        limit: Option<i32>,
    ) -> async_graphql::Result<Vec<RepoCandidate>> {
        let limit = limit.unwrap_or(2000).clamp(1, 2000) as usize;
        Ok(cached_repo_candidates(limit))
    }

    async fn files(
        &self,
        rev: Option<String>,
        repo: Option<String>,
        w: Option<bool>,
        patch: Option<String>,
    ) -> async_graphql::Result<Vec<FileEntry>> {
        let rev = rev.unwrap_or_else(|| "HEAD".to_string());
        if let Some(id) = patch {
            return files_from_patch(&id).map_err(async_graphql::Error::new);
        }
        let repo = repo.ok_or_else(|| async_graphql::Error::new("repo is required"))?;
        let cwd =
            repository_path(&repo).map_err(|e| async_graphql::Error::new(backend_error_text(e)))?;
        validate_revision(&rev).map_err(|e| async_graphql::Error::new(backend_error_text(e)))?;
        if rev == "HEAD"
            && !has_head(&cwd)
                .await
                .map_err(|e| async_graphql::Error::new(backend_error_text(e)))?
        {
            return Ok(Vec::new());
        }
        let plan = diff_plan_for_rev(&cwd, &rev, w.unwrap_or(false))
            .await
            .map_err(|e| async_graphql::Error::new(backend_error_text(e)))?;
        let numstat_args = plan.git_args(&["--numstat", "-z"], &[]);
        let status_args = plan.git_args(&["--name-status", "-z"], &[]);
        let diff_args = plan.git_args(&["--patch"], &[]);
        let (numstat, name_status, visible) = tokio::join!(
            tokio::process::Command::new("git")
                .current_dir(&cwd)
                .args(&numstat_args)
                .output(),
            tokio::process::Command::new("git")
                .current_dir(&cwd)
                .args(&status_args)
                .output(),
            count_visible_lines_from_git(&cwd, &diff_args),
        );
        let numstat =
            numstat.map_err(|e| async_graphql::Error::new(format!("git numstat: {e}")))?;
        let name_status =
            name_status.map_err(|e| async_graphql::Error::new(format!("git name-status: {e}")))?;
        if !numstat.status.success() || !name_status.status.success() {
            return Err(async_graphql::Error::new(format!(
                "git {rev}: {}{}",
                String::from_utf8_lossy(&numstat.stderr),
                String::from_utf8_lossy(&name_status.stderr),
            )));
        }
        let mut visible = visible.map_err(|e| async_graphql::Error::new(backend_error_text(e)))?;
        let untracked = if plan.include_untracked {
            untracked_files(&cwd, None)
                .await
                .map_err(|e| async_graphql::Error::new(backend_error_text(e)))?
        } else {
            Vec::new()
        };
        for file in &untracked {
            let patch_visible = count_visible_lines_per_file(&String::from_utf8_lossy(&file.diff));
            merge_visible_lines(&mut visible, patch_visible);
        }

        let mut entries: std::collections::BTreeMap<String, FileEntry> =
            std::collections::BTreeMap::new();
        for (path, additions, deletions) in parse_numstat(&numstat.stdout) {
            let (vis_u, vis_s) = visible
                .get(path)
                .map(|v| (v.unified, v.split))
                .unwrap_or((0, 0));
            entries.insert(
                path.into(),
                FileEntry {
                    path: path.into(),
                    old_path: None,
                    status: "modified".into(),
                    additions,
                    deletions,
                    visible_lines: vis_u,
                    visible_lines_split: vis_s,
                },
            );
        }
        for (path, status, old_path) in parse_name_status(&name_status.stdout) {
            // `--name-status -w` still reports files whose only changes are
            // whitespace, while `--numstat -w` and the patch omit them.
            if w.unwrap_or(false) && !entries.contains_key(path) {
                continue;
            }
            let (vis_u, vis_s) = visible
                .get(path)
                .map(|v| (v.unified, v.split))
                .unwrap_or((0, 0));
            entries
                .entry(path.into())
                .and_modify(|entry| {
                    entry.status = status.into();
                    entry.old_path = old_path.map(str::to_owned);
                })
                .or_insert_with(|| FileEntry {
                    path: path.into(),
                    old_path: old_path.map(str::to_owned),
                    status: status.into(),
                    additions: 0,
                    deletions: 0,
                    visible_lines: vis_u,
                    visible_lines_split: vis_s,
                });
        }
        for file in untracked {
            let (vis_u, vis_s) = visible
                .get(&file.path)
                .map(|v| (v.unified, v.split))
                .unwrap_or((0, 0));
            entries.insert(
                file.path.clone(),
                FileEntry {
                    path: file.path,
                    old_path: None,
                    status: "untracked".into(),
                    additions: file.additions,
                    deletions: 0,
                    visible_lines: vis_u,
                    visible_lines_split: vis_s,
                },
            );
        }
        Ok(entries.into_values().collect())
    }

    async fn commits(
        &self,
        limit: Option<i32>,
        skip: Option<i32>,
        repo: String,
    ) -> async_graphql::Result<Vec<Commit>> {
        let limit = limit.unwrap_or(50).clamp(1, 1000);
        let skip = skip.unwrap_or(0).max(0);
        let cwd =
            repository_path(&repo).map_err(|e| async_graphql::Error::new(backend_error_text(e)))?;
        if !has_head(&cwd)
            .await
            .map_err(|e| async_graphql::Error::new(backend_error_text(e)))?
        {
            return Ok(Vec::new());
        }
        let output = tokio::process::Command::new("git")
            .current_dir(cwd)
            .args([
                "log",
                &format!("-n{limit}"),
                &format!("--skip={skip}"),
                "--decorate=short",
                "--no-patch",
                "--no-show-signature",
                "-z",
                "--pretty=tformat:%H%x00%h%x00%s%x00%an%x00%ar%x00%D%x00%P",
            ])
            .output()
            .await
            .map_err(|e| async_graphql::Error::new(format!("git log failed: {e}")))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(async_graphql::Error::new(format!("git log: {stderr}")));
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let fields: Vec<_> = text.split_terminator('\0').collect();
        let commits = fields
            .as_chunks::<7>()
            .0
            .iter()
            .map(|parts| Commit {
                sha: parts[0].into(),
                short: parts[1].into(),
                message: parts[2].into(),
                author: parts[3].into(),
                when: parts[4].into(),
                refs: parts[5].into(),
                parents: parts[6].split_whitespace().map(String::from).collect(),
            })
            .collect();
        Ok(commits)
    }

    async fn branches(&self, repo: String) -> async_graphql::Result<Vec<GitRef>> {
        run_for_each_ref(&repo, &["refs/heads", "refs/remotes"]).await
    }

    async fn tags(&self, repo: String) -> async_graphql::Result<Vec<GitRef>> {
        run_for_each_ref(&repo, &["refs/tags"]).await
    }

    async fn tree(&self, repo: String, rev: Option<String>) -> async_graphql::Result<Vec<String>> {
        let rev = rev.unwrap_or_else(|| "HEAD".to_string());
        let cwd =
            repository_path(&repo).map_err(|e| async_graphql::Error::new(backend_error_text(e)))?;
        validate_revision(&rev).map_err(|e| async_graphql::Error::new(backend_error_text(e)))?;
        if rev == "HEAD"
            && !has_head(&cwd)
                .await
                .map_err(|e| async_graphql::Error::new(backend_error_text(e)))?
        {
            return Ok(Vec::new());
        }
        let output = tokio::process::Command::new("git")
            .current_dir(cwd)
            .args([
                "ls-tree",
                "-r",
                "--name-only",
                "-z",
                "--end-of-options",
                &rev,
                "--",
            ])
            .output()
            .await
            .map_err(|e| async_graphql::Error::new(format!("git ls-tree: {e}")))?;
        if !output.status.success() {
            return Err(async_graphql::Error::new(format!(
                "git ls-tree {rev}: {}",
                String::from_utf8_lossy(&output.stderr)
            )));
        }
        Ok(output
            .stdout
            .split(|&b| b == 0)
            .filter(|s| !s.is_empty())
            .filter_map(|s| std::str::from_utf8(s).ok().map(str::to_owned))
            .collect())
    }

    async fn comments(
        &self,
        repo: String,
        rev: String,
        w: Option<bool>,
    ) -> async_graphql::Result<Vec<ReviewComment>> {
        load_comments(&comment_path(&repo, &rev, w.unwrap_or(false)).await?)
            .map_err(|e| async_graphql::Error::new(format!("load comments: {e}")))
    }
}

async fn run_for_each_ref(repo: &str, patterns: &[&str]) -> async_graphql::Result<Vec<GitRef>> {
    let mut args: Vec<&str> = vec![
        "for-each-ref",
        "--format=%(refname:short)%09%(objectname:short)%09%(HEAD)%09%(symref)",
    ];
    args.extend(patterns);
    let output = tokio::process::Command::new("git")
        .current_dir(
            repository_path(repo).map_err(|e| async_graphql::Error::new(backend_error_text(e)))?,
        )
        .args(&args)
        .output()
        .await
        .map_err(|e| async_graphql::Error::new(format!("git for-each-ref: {e}")))?;
    if !output.status.success() {
        return Err(async_graphql::Error::new(format!(
            "git for-each-ref: {}",
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    let s = String::from_utf8_lossy(&output.stdout);
    let refs = s
        .lines()
        .filter_map(|line| {
            let parts: Vec<&str> = line.splitn(4, '\t').collect();
            if parts.len() < 2 {
                return None;
            }
            // refs/remotes/<remote>/HEAD is a pointer to another listed branch.
            if parts
                .get(3)
                .is_some_and(|symref| symref.starts_with("refs/remotes/"))
            {
                return None;
            }
            Some(GitRef {
                name: parts[0].to_string(),
                short_sha: parts[1].to_string(),
                is_current: parts.get(2).is_some_and(|s| *s == "*"),
            })
        })
        .collect();
    Ok(refs)
}

pub struct Mutation;

#[Object]
impl Mutation {
    async fn set_preferences(&self, theme: Option<String>) -> async_graphql::Result<Preferences> {
        let _guard = STORE_LOCK.lock().await;
        let mut prefs = load_preferences();
        if let Some(t) = theme {
            if t != "light" && t != "dark" {
                return Err(async_graphql::Error::new(format!("invalid theme: {t}")));
            }
            prefs.theme = t;
        }
        save_preferences(&prefs)
            .map_err(|e| async_graphql::Error::new(format!("save preferences: {e}")))?;
        Ok(prefs)
    }

    async fn add_comment(
        &self,
        repo: String,
        rev: String,
        w: Option<bool>,
        input: ReviewCommentInput,
    ) -> async_graphql::Result<Vec<ReviewComment>> {
        if input.side != "additions" && input.side != "deletions" {
            return Err(async_graphql::Error::new(format!(
                "invalid side: {}",
                input.side
            )));
        }
        let path = comment_path(&repo, &rev, w.unwrap_or(false)).await?;
        let _guard = STORE_LOCK.lock().await;
        let mut comments = load_comments(&path)
            .map_err(|e| async_graphql::Error::new(format!("load comments: {e}")))?;
        comments.push(ReviewComment {
            id: new_comment_id(&input),
            path: input.path,
            side: input.side,
            start_line_number: input.start_line_number,
            end_line_number: input.end_line_number,
            author: input.author,
            body: input.body,
            created_at: now_millis().to_string(),
        });
        save_comments(&path, &comments)
            .map_err(|e| async_graphql::Error::new(format!("save comments: {e}")))?;
        Ok(comments)
    }

    async fn delete_comment(
        &self,
        repo: String,
        rev: String,
        w: Option<bool>,
        id: String,
    ) -> async_graphql::Result<Vec<ReviewComment>> {
        let path = comment_path(&repo, &rev, w.unwrap_or(false)).await?;
        let _guard = STORE_LOCK.lock().await;
        let comments = load_comments(&path)
            .map_err(|e| async_graphql::Error::new(format!("load comments: {e}")))?;
        let next = comments
            .into_iter()
            .filter(|comment| comment.id != id)
            .collect::<Vec<_>>();
        save_comments(&path, &next)
            .map_err(|e| async_graphql::Error::new(format!("save comments: {e}")))?;
        Ok(next)
    }

    async fn clear_comments(
        &self,
        repo: String,
        rev: String,
        w: Option<bool>,
    ) -> async_graphql::Result<Vec<ReviewComment>> {
        let path = comment_path(&repo, &rev, w.unwrap_or(false)).await?;
        let _guard = STORE_LOCK.lock().await;
        save_comments(&path, &[])
            .map_err(|e| async_graphql::Error::new(format!("save comments: {e}")))?;
        Ok(Vec::new())
    }

    async fn record_recent(
        &self,
        repo: String,
        spec: Option<String>,
    ) -> async_graphql::Result<Vec<RecentEntry>> {
        let repo = resolve_repo(&repo)
            .await
            .map_err(async_graphql::Error::new)?;
        let _guard = STORE_LOCK.lock().await;
        let mut recents =
            load_recents().map_err(|e| async_graphql::Error::new(format!("load recents: {e}")))?;
        let previous = recents
            .iter()
            .find(|entry| entry.repo == repo)
            .and_then(|entry| entry.spec.clone());
        recents.retain(|entry| entry.repo != repo);
        recents.insert(
            0,
            RecentEntry {
                repo,
                spec: spec.filter(|s| !s.trim().is_empty()).or(previous),
                visited_at: now_millis().to_string(),
            },
        );
        recents.truncate(12);
        save_recents(&recents)
            .map_err(|e| async_graphql::Error::new(format!("save recents: {e}")))?;
        Ok(recents)
    }

    async fn remove_recent(&self, repo: String) -> async_graphql::Result<Vec<RecentEntry>> {
        let _guard = STORE_LOCK.lock().await;
        let mut recents =
            load_recents().map_err(|e| async_graphql::Error::new(format!("load recents: {e}")))?;
        recents.retain(|entry| entry.repo != repo);
        save_recents(&recents)
            .map_err(|e| async_graphql::Error::new(format!("save recents: {e}")))?;
        Ok(recents)
    }
}

pub type AppSchema = Schema<Query, Mutation, EmptySubscription>;

pub fn build_schema() -> AppSchema {
    Schema::build(Query, Mutation, EmptySubscription).finish()
}

async fn resolve_repo(repo: &str) -> Result<String, String> {
    let path = repository_path(repo).map_err(backend_error_text)?;
    if !path.exists() {
        return Err(format!("path does not exist: {}", path.display()));
    }
    if !path.is_dir() {
        return Err(format!("not a directory: {}", path.display()));
    }
    let output = tokio::process::Command::new("git")
        .current_dir(&path)
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .await
        .map_err(|e| format!("git rev-parse: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "not a git repository: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let root = output.stdout.strip_suffix(b"\n").unwrap_or(&output.stdout);
    String::from_utf8(root.to_vec()).map_err(|_| "repository path is not valid UTF-8".into())
}

fn cached_repo_candidates(limit: usize) -> Vec<RepoCandidate> {
    static CANDIDATES: OnceLock<Mutex<Option<Vec<RepoCandidate>>>> = OnceLock::new();
    let cache = CANDIDATES.get_or_init(|| Mutex::new(None));
    let mut guard = cache.lock().unwrap();
    if let Some(candidates) = &*guard {
        return candidates.iter().take(limit).cloned().collect();
    }
    let candidates = discover_repo_candidates(2000);
    let out = candidates.iter().take(limit).cloned().collect();
    *guard = Some(candidates);
    out
}

fn discover_repo_candidates(limit: usize) -> Vec<RepoCandidate> {
    let root = repo_scan_root();
    let mut out = Vec::new();
    scan_repo_candidates(&root, 0, 5, limit, &mut out);
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out.truncate(limit);
    out
}

fn repo_scan_root() -> PathBuf {
    if let Ok(output) = std::process::Command::new("ghq").arg("root").output() {
        if output.status.success() {
            let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if !path.is_empty() {
                return PathBuf::from(path);
            }
        }
    }
    std::env::var("HOME")
        .map(|home| PathBuf::from(home).join("ghq"))
        .unwrap_or_else(|_| PathBuf::from("ghq"))
}

fn scan_repo_candidates(
    dir: &Path,
    depth: usize,
    max_depth: usize,
    limit: usize,
    out: &mut Vec<RepoCandidate>,
) {
    if out.len() >= limit || depth > max_depth {
        return;
    }
    if dir.join(".git").exists() {
        out.push(RepoCandidate {
            path: dir.to_string_lossy().into_owned(),
            source: "discovered".into(),
        });
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut dirs = entries
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| {
            let path = entry.path();
            if entry.file_type().ok()?.is_dir() {
                Some(path)
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    dirs.sort();
    for child in dirs {
        scan_repo_candidates(&child, depth + 1, max_depth, limit, out);
        if out.len() >= limit {
            return;
        }
    }
}

async fn graphql_handler(schema: Extension<AppSchema>, req: GraphQLRequest) -> GraphQLResponse {
    schema.execute(req.into_inner()).await.into()
}

/// Origins of the portless dev frontend, which calls the API cross-site.
const DEV_ORIGINS: [&str; 2] = ["https://sa.localhost", "http://sa.localhost"];

/// Browsers send some cross-site POST requests without a CORS preflight, so an
/// unrelated web page could run mutations. Requests from other clients carry no
/// `Sec-Fetch-Site` header and pass through.
fn is_untrusted_cross_site(headers: &HeaderMap) -> bool {
    let header = |name| headers.get(name).and_then(|v| v.to_str().ok());
    header("sec-fetch-site") == Some("cross-site")
        && !header("origin").is_some_and(|origin| DEV_ORIGINS.contains(&origin))
}

/// A web page can point its own host name at 127.0.0.1 (DNS rebinding) and is
/// then same-origin with this server, so only accept names that always mean
/// this machine. `PORTLESS_URL` names the proxy of a dev session.
fn is_local_host(host: &str, portless_url: Option<&str>) -> bool {
    let name = |authority: &str| {
        let name = match authority.rsplit_once(':') {
            Some((name, port)) if port.bytes().all(|b| b.is_ascii_digit()) => name,
            _ => authority,
        };
        name.to_ascii_lowercase()
    };
    let host = name(host);
    host == "127.0.0.1"
        || host == "localhost"
        || host.ends_with(".localhost")
        || portless_url
            .and_then(|url| url.parse::<Uri>().ok())
            .and_then(|url| url.authority().map(|authority| name(authority.as_str())))
            .is_some_and(|allowed| allowed == host)
}

async fn reject_foreign_host(req: Request, next: Next) -> Response {
    // Browsers always send Host.
    if let Some(host) = req.headers().get(header::HOST) {
        let portless_url = std::env::var("PORTLESS_URL").ok();
        if !host
            .to_str()
            .is_ok_and(|host| is_local_host(host, portless_url.as_deref()))
        {
            return (StatusCode::FORBIDDEN, "unknown host rejected").into_response();
        }
    }
    next.run(req).await
}

async fn reject_cross_site(req: Request, next: Next) -> Response {
    if is_untrusted_cross_site(req.headers()) {
        return (StatusCode::FORBIDDEN, "cross-site request rejected").into_response();
    }
    next.run(req).await
}

#[derive(Deserialize)]
struct DiffParams {
    rev: Option<String>,
    path: Option<String>,
    repo: Option<String>,
    patch: Option<String>,
    w: Option<String>,
}

#[derive(Deserialize)]
struct BlobParams {
    rev: String,
    path: String,
    repo: Option<String>,
    patch: Option<String>,
}

fn is_working(s: &str) -> bool {
    s.eq_ignore_ascii_case("WORKING")
}

fn is_staging(s: &str) -> bool {
    s.eq_ignore_ascii_case("STAGING")
}

struct DiffPlan {
    subcmd: &'static str,
    args: Vec<String>,
    include_untracked: bool,
}

impl DiffPlan {
    fn git_args(&self, format: &[&str], paths: &[&str]) -> Vec<String> {
        let mut args: Vec<String> = [
            "--literal-pathspecs",
            "-c",
            "core.quotePath=false",
            self.subcmd,
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "--submodule=short",
            "--find-renames",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        if self.subcmd == "show" {
            args.push("--no-show-signature".into());
        }
        args.extend(format.iter().map(|s| (*s).to_owned()));
        args.extend(self.args.iter().cloned());
        args.push("--".into());
        args.extend(paths.iter().map(|path| (*path).to_owned()));
        args
    }
}

async fn has_head(repo: &Path) -> Result<bool, BackendError> {
    let output = tokio::process::Command::new("git")
        .current_dir(repo)
        .args(["rev-parse", "--verify", "--quiet", "HEAD"])
        .output()
        .await
        .map_err(|e| BackendError::Internal(format!("git rev-parse failed: {e}")))?;
    match output.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(BackendError::BadRequest(format!(
            "git rev-parse: {}",
            String::from_utf8_lossy(&output.stderr)
        ))),
    }
}

async fn diff_plan_for_rev(
    repo: &Path,
    rev: &str,
    ignore_ws: bool,
) -> Result<DiffPlan, BackendError> {
    let mut plan = base_diff_plan(rev);
    if (is_working(rev) || is_staging(rev)) && !has_head(repo).await? {
        plan.args.pop(); // The implicit HEAD has not been created yet.
        if is_working(rev) {
            // Git recognizes its empty tree without a write. Derive the ID for
            // the repository's hash format rather than hardcoding a SHA-1.
            let output = tokio::process::Command::new("git")
                .current_dir(repo)
                .args(["hash-object", "-t", "tree", "--stdin"])
                .stdin(Stdio::null())
                .output()
                .await
                .map_err(|e| BackendError::Internal(format!("git hash-object failed: {e}")))?;
            if !output.status.success() {
                return Err(BackendError::Internal(format!(
                    "git hash-object: {}",
                    String::from_utf8_lossy(&output.stderr)
                )));
            }
            plan.args
                .push(String::from_utf8_lossy(&output.stdout).trim().to_owned());
        }
    }
    if plan.subcmd == "show" {
        // `git show` prints an annotated tag's header ahead of its commit.
        // Leave the revision as is when it does not name a commit, so that
        // `git show` reports the error.
        let output = tokio::process::Command::new("git")
            .current_dir(repo)
            .args(["rev-parse", "--verify", "--quiet"])
            .arg(format!("{rev}^{{commit}}"))
            .output()
            .await
            .map_err(|e| BackendError::Internal(format!("git rev-parse failed: {e}")))?;
        if output.status.success() {
            plan.args.pop();
            plan.args
                .push(String::from_utf8_lossy(&output.stdout).trim().to_owned());
        }
    }
    if ignore_ws {
        plan.args.insert(0, "-w".into());
    }
    // Keep Git options and revisions separate even for HTTP and IPC callers.
    let revision_index = plan
        .args
        .iter()
        .position(|arg| !arg.starts_with('-'))
        .unwrap_or(plan.args.len());
    plan.args.insert(revision_index, "--end-of-options".into());
    Ok(plan)
}

fn base_diff_extras(rev: &str) -> (&'static str, Vec<String>) {
    let plan = base_diff_plan(rev);
    (plan.subcmd, plan.args)
}

fn base_diff_plan(rev: &str) -> DiffPlan {
    if is_working(rev) {
        return DiffPlan {
            subcmd: "diff",
            args: vec!["HEAD".into()],
            include_untracked: true,
        };
    }
    if is_staging(rev) {
        return DiffPlan {
            subcmd: "diff",
            args: vec!["--cached".into(), "HEAD".into()],
            include_untracked: false,
        };
    }
    let parts = if let Some(idx) = rev.find("...") {
        Some((&rev[..idx], &rev[idx + 3..]))
    } else {
        rev.find("..").map(|idx| (&rev[..idx], &rev[idx + 2..]))
    };
    if let Some((base, head)) = parts {
        let base_working = is_working(base);
        let head_working = is_working(head);
        let base_staging = is_staging(base);
        let head_staging = is_staging(head);
        let base_special = base_working || base_staging;
        let head_special = head_working || head_staging;
        if base_special || head_special {
            if (base_staging && head_working) || (base_working && head_staging) {
                return DiffPlan {
                    subcmd: "diff",
                    args: vec![],
                    include_untracked: true,
                };
            }
            let commit = if base_special { head } else { base };
            let cached = base_staging || head_staging;
            return if cached {
                DiffPlan {
                    subcmd: "diff",
                    args: vec!["--cached".into(), commit.into()],
                    include_untracked: false,
                }
            } else {
                DiffPlan {
                    subcmd: "diff",
                    args: vec![commit.into()],
                    include_untracked: base_working || head_working,
                }
            };
        }
        return DiffPlan {
            subcmd: "diff",
            args: vec![rev.into()],
            include_untracked: false,
        };
    }
    DiffPlan {
        subcmd: "show",
        args: vec![
            "--format=".into(),
            "-m".into(),
            "--first-parent".into(),
            rev.into(),
        ],
        include_untracked: false,
    }
}

enum HunkLine {
    Addition,
    Deletion,
    Context,
}

/// Lines still owed to the current hunk according to its `@@` header. Text
/// after the last hunk, such as the `-- ` signature of `git format-patch`, is
/// not part of the diff. A combined diff has one old range and one marker
/// column per parent; `old` is then the sum over all parents.
#[derive(Default)]
struct HunkCursor {
    old: u64,
    new: u64,
    parents: usize,
}

impl HunkCursor {
    fn from_header(line: &str) -> Self {
        let parents = line.bytes().take_while(|&b| b == b'@').count().max(2) - 1;
        let count = |sign: char| {
            let mut ranges = line
                .split_whitespace()
                .skip(1)
                .take(parents + 1)
                .filter_map(|part| part.strip_prefix(sign))
                .map(|range| match range.split_once(',') {
                    Some((_, count)) => count.parse::<u64>().ok(),
                    None => Some(1),
                })
                .peekable();
            ranges.peek()?;
            ranges.try_fold(0u64, |sum, count| Some(sum.saturating_add(count?)))
        };
        let (old, new) = count('-').zip(count('+')).unwrap_or((u64::MAX, u64::MAX));
        Self { old, new, parents }
    }

    fn advance(&mut self, line: &str) -> Option<HunkLine> {
        if self.old == 0 && self.new == 0 {
            return None;
        }
        let markers = line.as_bytes();
        let markers = &markers[..markers.len().min(self.parents)];
        // Some tools strip the trailing space of an empty context line.
        if !markers.iter().all(|b| matches!(b, b' ' | b'+' | b'-')) {
            return None;
        }
        let in_parents = |marker| markers.iter().filter(|&&b| b == marker).count() as u64;
        let deletions = in_parents(b'-');
        if deletions > 0 {
            self.old = self.old.saturating_sub(deletions);
            return Some(HunkLine::Deletion);
        }
        let additions = in_parents(b'+');
        self.old = self.old.saturating_sub(self.parents as u64 - additions);
        self.new = self.new.saturating_sub(1);
        Some(if additions > 0 {
            HunkLine::Addition
        } else {
            HunkLine::Context
        })
    }
}

#[derive(Clone, Copy)]
struct VisibleLines {
    unified: i32,
    split: i32,
}

struct VisibleLineCounter {
    out: std::collections::HashMap<String, VisibleLines>,
    current_path: Option<String>,
    unified_body: i32,
    split_body: i32,
    hunks: i32,
    in_hunk: bool,
    cursor: HunkCursor,
    group_adds: i32,
    group_dels: i32,
}

impl VisibleLineCounter {
    fn new() -> Self {
        Self {
            out: std::collections::HashMap::new(),
            current_path: None,
            unified_body: 0,
            split_body: 0,
            hunks: 0,
            in_hunk: false,
            cursor: HunkCursor::default(),
            group_adds: 0,
            group_dels: 0,
        }
    }

    fn ingest(&mut self, line: &str) {
        let header = if let Some(rest) = line.strip_prefix("diff --git ") {
            Some(parse_diff_git_new_path(rest))
        } else {
            // Conflicted files have a combined diff.
            line.strip_prefix("diff --cc ")
                .or_else(|| line.strip_prefix("diff --combined "))
                .map(parse_git_path)
        };
        if let Some(path) = header {
            self.flush_group();
            self.commit();
            self.current_path = path;
            self.unified_body = 0;
            self.split_body = 0;
            self.hunks = 0;
            self.in_hunk = false;
        } else if line.starts_with("@@") {
            self.flush_group();
            self.hunks += 1;
            self.in_hunk = true;
            self.cursor = HunkCursor::from_header(line);
        } else if !self.in_hunk {
            if let Some(path) = patch_metadata_path(line) {
                self.current_path = path;
            }
        } else {
            match self.cursor.advance(line) {
                Some(HunkLine::Addition) => {
                    self.unified_body += 1;
                    self.group_adds += 1;
                }
                Some(HunkLine::Deletion) => {
                    self.unified_body += 1;
                    self.group_dels += 1;
                }
                Some(HunkLine::Context) => {
                    self.unified_body += 1;
                    self.flush_group();
                    self.split_body += 1;
                }
                None => {}
            }
        }
    }

    fn finish(mut self) -> std::collections::HashMap<String, VisibleLines> {
        self.flush_group();
        self.commit();
        self.out
    }

    fn flush_group(&mut self) {
        if self.group_adds > 0 || self.group_dels > 0 {
            self.split_body += std::cmp::max(self.group_adds, self.group_dels);
            self.group_adds = 0;
            self.group_dels = 0;
        }
    }

    fn commit(&mut self) {
        if let Some(p) = &self.current_path {
            if self.hunks > 0 {
                self.out
                    .entry(p.clone())
                    .and_modify(|v| {
                        v.unified += self.unified_body + self.hunks;
                        v.split += self.split_body + self.hunks;
                    })
                    .or_insert(VisibleLines {
                        unified: self.unified_body + self.hunks,
                        split: self.split_body + self.hunks,
                    });
            }
        }
    }
}

/// Walk a unified-diff output and return, per file, the row count pierre/diffs
/// will paint in each mode. Mirrors pierre's `unifiedLineCount` /
/// `splitLineCount` (see `parsePatchFiles.ts`):
///
/// - unified: 1 per hunk header + every body line (additions, deletions,
///   context). `\ No newline at end of file` is metadata, not a row.
/// - split: 1 per hunk header + context lines + sum over each change group
///   of `max(adds, dels)` since pierre stacks paired add/del rows side by
///   side, while unmatched leftovers cascade onto their own rows.
///
/// Inter-hunk expand rows are pierre-internal and only appear when context
/// is collapsed, so we deliberately under-count by ≤1 row per gap to avoid
/// permanent whitespace; the tiny CLS during streaming is preferable.
fn count_visible_lines_per_file(diff: &str) -> std::collections::HashMap<String, VisibleLines> {
    let mut counter = VisibleLineCounter::new();
    for line in diff.lines() {
        counter.ingest(line);
    }
    counter.finish()
}

async fn count_visible_lines_from_git(
    repo: &Path,
    args: &[String],
) -> Result<std::collections::HashMap<String, VisibleLines>, BackendError> {
    let mut child = tokio::process::Command::new("git")
        .current_dir(repo)
        .args(args)
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| BackendError::Internal(format!("git diff failed: {e}")))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| BackendError::Internal("git diff stdout unavailable".into()))?;
    let mut reader = BufReader::new(stdout);
    let mut line = Vec::new();
    let mut counter = VisibleLineCounter::new();
    while reader
        .read_until(b'\n', &mut line)
        .await
        .map_err(|e| BackendError::Internal(format!("read git diff: {e}")))?
        != 0
    {
        let text = String::from_utf8_lossy(&line);
        counter.ingest(text.trim_end_matches('\n'));
        line.clear();
    }
    let status = child
        .wait()
        .await
        .map_err(|e| BackendError::Internal(format!("wait git diff: {e}")))?;
    if !status.success() {
        return Err(BackendError::BadRequest(format!(
            "git diff exited with {status}"
        )));
    }
    Ok(counter.finish())
}

async fn hash_diff(repo: &Path, rev: &str, ignore_ws: bool) -> Result<String, BackendError> {
    validate_revision(rev)?;
    if rev == "HEAD" && !has_head(repo).await? {
        return Ok(FnvHasher::new().finish_hex());
    }
    let plan = diff_plan_for_rev(repo, rev, ignore_ws).await?;
    let args = plan.git_args(&["--patch"], &[]);
    let mut child = tokio::process::Command::new("git")
        .current_dir(repo)
        .args(&args)
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| BackendError::Internal(format!("git diff failed: {e}")))?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| BackendError::Internal("git diff stdout unavailable".into()))?;
    let mut hasher = FnvHasher::new();
    let mut buf = [0u8; 8192];
    loop {
        let read = stdout
            .read(&mut buf)
            .await
            .map_err(|e| BackendError::Internal(format!("read git diff: {e}")))?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
    }
    let status = child
        .wait()
        .await
        .map_err(|e| BackendError::Internal(format!("wait git diff: {e}")))?;
    if !status.success() {
        return Err(BackendError::BadRequest(format!(
            "git diff exited with {status}"
        )));
    }
    if plan.include_untracked {
        for file in untracked_files(repo, None).await? {
            hasher.update(&file.diff);
        }
    }
    Ok(hasher.finish_hex())
}

fn merge_visible_lines(
    base: &mut std::collections::HashMap<String, VisibleLines>,
    extra: std::collections::HashMap<String, VisibleLines>,
) {
    for (path, lines) in extra {
        base.entry(path)
            .and_modify(|v| {
                v.unified += lines.unified;
                v.split += lines.split;
            })
            .or_insert(lines);
    }
}

fn parse_numstat(bytes: &[u8]) -> Vec<(&str, i32, i32)> {
    let mut records = bytes.split(|&b| b == 0);
    let mut entries = Vec::new();
    while let Some(record) = records.next() {
        let mut columns = record.splitn(3, |&b| b == b'\t');
        let (Some(add), Some(del), Some(mut path)) =
            (columns.next(), columns.next(), columns.next())
        else {
            continue;
        };
        if path.is_empty() {
            // Renames and copies encode their old and new paths as separate
            // records after the two counts and the empty third column.
            let (Some(_old), Some(new)) = (records.next(), records.next()) else {
                break;
            };
            path = new;
        }
        if let Ok(path) = std::str::from_utf8(path) {
            let count = |b| {
                std::str::from_utf8(b)
                    .ok()
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0)
            };
            entries.push((path, count(add), count(del)));
        }
    }
    entries
}

/// Path, status, and the old path of a rename or copy.
fn parse_name_status(bytes: &[u8]) -> Vec<(&str, &'static str, Option<&str>)> {
    let mut records = bytes.split(|&b| b == 0);
    let mut entries = Vec::new();
    while let Some(code) = records.next().and_then(|s| s.first()) {
        let status = match code {
            b'A' => "added",
            b'D' => "deleted",
            b'R' => "renamed",
            b'C' => "copied",
            _ => "modified",
        };
        let Some(mut path) = records.next() else {
            break;
        };
        let mut old_path = None;
        if matches!(code, b'R' | b'C') {
            let Some(new) = records.next() else { break };
            old_path = std::str::from_utf8(path).ok();
            path = new;
        }
        if let Ok(path) = std::str::from_utf8(path) {
            entries.push((path, status, old_path));
        }
    }
    entries
}

/// Decode Git's C-quoted path headers without changing literal spaces/tabs.
fn parse_git_path(raw: &str) -> Option<String> {
    if !raw.starts_with('"') {
        return Some(raw.to_owned());
    }
    let mut bytes = raw.strip_prefix('"')?.strip_suffix('"')?.bytes();
    let mut out = Vec::new();
    while let Some(b) = bytes.next() {
        if b != b'\\' {
            out.push(b);
            continue;
        }
        let b = match bytes.next()? {
            b'a' => 7,
            b'b' => 8,
            b't' => b'\t',
            b'n' => b'\n',
            b'v' => 11,
            b'f' => 12,
            b'r' => b'\r',
            b'"' => b'"',
            b'\\' => b'\\',
            first @ b'0'..=b'3' => {
                let second = bytes.next()?;
                let third = bytes.next()?;
                if !(b'0'..=b'7').contains(&second) || !(b'0'..=b'7').contains(&third) {
                    return None;
                }
                (first - b'0') * 64 + (second - b'0') * 8 + (third - b'0')
            }
            _ => return None,
        };
        out.push(b);
    }
    String::from_utf8(out).ok()
}

fn parse_diff_git_new_path(rest: &str) -> Option<String> {
    let rhs = if let Some(quoted) = rest.strip_prefix('"') {
        let mut escaped = false;
        let end = quoted.char_indices().find_map(|(i, c)| {
            if escaped {
                escaped = false;
                None
            } else if c == '\\' {
                escaped = true;
                None
            } else {
                (c == '"').then_some(i)
            }
        })?;
        quoted.get(end + 1..)?.strip_prefix(' ')?
    } else if let Some((_, rhs)) = rest.rsplit_once(" \"b/") {
        return parse_git_path(&format!("\"b/{rhs}"))?
            .strip_prefix("b/")
            .map(str::to_owned);
    } else {
        // Prefer the unambiguous split for a same-name file even when its path
        // contains a literal " b/". Renames have separate metadata below.
        let lhs = rest.strip_prefix("a/")?;
        if let Some((i, _)) = lhs
            .match_indices(" b/")
            .find(|(i, _)| lhs[..*i] == lhs[*i + 3..])
        {
            return Some(lhs[i + 3..].to_owned());
        }
        return lhs.rsplit_once(" b/").map(|(_, path)| path.to_owned());
    };
    parse_git_path(rhs)?.strip_prefix("b/").map(str::to_owned)
}

fn patch_metadata_path(line: &str) -> Option<Option<String>> {
    if let Some(path) = line
        .strip_prefix("rename to ")
        .or_else(|| line.strip_prefix("copy to "))
    {
        return Some(parse_git_path(path));
    }
    for (marker, prefix) in [("--- ", "a/"), ("+++ ", "b/")] {
        if let Some(raw) = line.strip_prefix(marker) {
            if raw == "/dev/null" {
                return None;
            }
            return Some(
                parse_git_path(raw.trim_end_matches('\t'))
                    .and_then(|path| path.strip_prefix(prefix).map(str::to_owned)),
            );
        }
    }
    None
}

fn repository_path(repo: &str) -> Result<PathBuf, BackendError> {
    let path = PathBuf::from(repo);
    if !path.is_absolute() {
        return Err(BackendError::BadRequest(
            "repo must be an absolute path".into(),
        ));
    }
    Ok(top_level(path))
}

/// Git reports some paths relative to the current directory, so run it in the
/// top level of the work tree. This runs on every request and therefore looks
/// for `.git` itself. A path outside a work tree, such as a bare repository,
/// is returned as is.
fn top_level(path: PathBuf) -> PathBuf {
    if path.join(".git").exists() {
        return path;
    }
    let Ok(real) = path.canonicalize() else {
        return path;
    };
    for dir in real.ancestors() {
        if dir.join(".git").exists() {
            return dir.to_owned();
        }
        if dir.join("HEAD").is_file() && dir.join("objects").is_dir() {
            break;
        }
    }
    path
}

fn validate_revision(rev: &str) -> Result<(), BackendError> {
    let invalid = |part: &str| part.starts_with('-') || part.contains('\0');
    let has_invalid_endpoint =
        if let Some((base, head)) = rev.split_once("...").or_else(|| rev.split_once("..")) {
            invalid(base) || invalid(head)
        } else {
            invalid(rev)
        };
    if rev.is_empty() || has_invalid_endpoint {
        return Err(BackendError::BadRequest("invalid revision or range".into()));
    }
    Ok(())
}

fn validate_file_path(path: &str) -> Result<(), BackendError> {
    use std::path::Component;
    if path.is_empty()
        || path.contains('\0')
        || path
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
        || Path::new(path)
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(BackendError::BadRequest(
            "path must be a repository-relative file path".into(),
        ));
    }
    Ok(())
}

pub enum BackendError {
    Internal(String),
    BadRequest(String),
    NotFound(String),
}

fn backend_error_text(err: BackendError) -> String {
    match err {
        BackendError::Internal(msg) => msg,
        BackendError::BadRequest(msg) => msg,
        BackendError::NotFound(msg) => msg,
    }
}

struct UntrackedFile {
    path: String,
    additions: i32,
    diff: Vec<u8>,
}

async fn untracked_files(
    repo: &Path,
    path: Option<&str>,
) -> Result<Vec<UntrackedFile>, BackendError> {
    let mut args = vec![
        "--literal-pathspecs",
        "ls-files",
        "--others",
        "--exclude-standard",
        "-z",
    ];
    if let Some(p) = path {
        args.push("--");
        args.push(p);
    }
    let output = tokio::process::Command::new("git")
        .current_dir(repo)
        .args(&args)
        .output()
        .await
        .map_err(|e| BackendError::Internal(format!("git ls-files failed: {e}")))?;
    if !output.status.success() {
        return Err(BackendError::BadRequest(format!(
            "git ls-files: {}",
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    let mut files = Vec::new();
    for raw in output.stdout.split(|b| *b == 0).filter(|p| !p.is_empty()) {
        let Ok(path) = std::str::from_utf8(raw) else {
            continue;
        };
        let full_path = repo.join(path);
        let meta = match tokio::fs::symlink_metadata(&full_path).await {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                return Err(BackendError::Internal(format!(
                    "metadata {}: {e}",
                    full_path.display()
                )))
            }
        };
        let (bytes, mode) = if meta.is_symlink() {
            // Review the link target text, like Git, not the linked file.
            let target = tokio::fs::read_link(&full_path).await.map_err(|e| {
                BackendError::Internal(format!("read link {}: {e}", full_path.display()))
            })?;
            (target.as_os_str().as_encoded_bytes().to_vec(), "120000")
        } else if meta.is_file() {
            let bytes = tokio::fs::read(&full_path).await.map_err(|e| {
                BackendError::Internal(format!("read {}: {e}", full_path.display()))
            })?;
            (bytes, regular_file_mode(&meta))
        } else {
            // Git can list an embedded checkout as one untracked directory.
            continue;
        };
        let additions = if bytes.contains(&0) {
            0
        } else {
            bytes
                .split_inclusive(|&b| b == b'\n')
                .count()
                .try_into()
                .unwrap_or(i32::MAX)
        };
        files.push(UntrackedFile {
            path: path.into(),
            additions,
            diff: render_untracked_diff(path, &bytes, mode),
        });
    }
    Ok(files)
}

fn regular_file_mode(_meta: &std::fs::Metadata) -> &'static str {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if _meta.permissions().mode() & 0o111 != 0 {
            return "100755";
        }
    }
    "100644"
}

fn quote_git_path(prefix: &str, path: &str) -> String {
    let mut quoted = String::new();
    for c in path.chars() {
        match c {
            '"' => quoted.push_str("\\\""),
            '\\' => quoted.push_str("\\\\"),
            '\t' => quoted.push_str("\\t"),
            '\r' => quoted.push_str("\\r"),
            '\n' => quoted.push_str("\\n"),
            c if c.is_ascii_control() => quoted.push_str(&format!("\\{:03o}", c as u8)),
            c => quoted.push(c),
        }
    }
    if quoted == path {
        format!("{prefix}{path}")
    } else {
        format!("\"{prefix}{quoted}\"")
    }
}

fn render_untracked_diff(path: &str, bytes: &[u8], mode: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let old_label = quote_git_path("a/", path);
    let new_label = quote_git_path("b/", path);
    out.extend_from_slice(format!("diff --git {old_label} {new_label}\n").as_bytes());
    out.extend_from_slice(format!("new file mode {mode}\n").as_bytes());
    out.extend_from_slice(b"index 0000000..0000000\n");
    if bytes.is_empty() {
        return out;
    }
    if bytes.contains(&0) {
        out.extend_from_slice(
            format!("Binary files /dev/null and {new_label} differ\n").as_bytes(),
        );
        return out;
    }
    let additions = bytes.split_inclusive(|&b| b == b'\n').count();
    out.extend_from_slice(b"--- /dev/null\n");
    out.extend_from_slice(format!("+++ {new_label}\n").as_bytes());
    out.extend_from_slice(format!("@@ -0,0 +1,{additions} @@\n").as_bytes());
    for line in bytes.split_inclusive(|&b| b == b'\n') {
        out.push(b'+');
        out.extend_from_slice(line);
    }
    if !bytes.ends_with(b"\n") {
        out.push(b'\n');
        out.extend_from_slice(b"\\ No newline at end of file\n");
    }
    out
}

/// True when the first file of a patch is reported as new.
fn adds_file(patch: &[u8]) -> bool {
    patch
        .split(|&b| b == b'\n')
        .nth(1)
        .is_some_and(|line| line.starts_with(b"new file mode "))
}

pub async fn diff_text(
    rev: &str,
    repo: &str,
    path: Option<&str>,
    ignore_ws: bool,
) -> Result<Vec<u8>, BackendError> {
    let repo = repository_path(repo)?;
    validate_revision(rev)?;
    if let Some(path) = path {
        validate_file_path(path)?;
    }
    if rev == "HEAD" && !has_head(&repo).await? {
        return Ok(Vec::new());
    }
    let plan = diff_plan_for_rev(&repo, rev, ignore_ws).await?;
    let run = async |format: &[&str], paths: &[&str]| {
        let output = tokio::process::Command::new("git")
            .current_dir(&repo)
            .args(plan.git_args(format, paths))
            .output()
            .await
            .map_err(|e| BackendError::Internal(format!("git failed: {e}")))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(BackendError::BadRequest(format!("git {rev}: {stderr}")));
        }
        Ok(output.stdout)
    };
    let mut stdout = run(&["--patch"], path.as_slice()).await?;
    if let Some(path) = path.filter(|_| adds_file(&stdout)) {
        // Git pairs a rename only when it sees both paths.
        let renames = run(&["--name-status", "-z", "--diff-filter=R"], &[]).await?;
        let old_path = parse_name_status(&renames)
            .into_iter()
            .find_map(|(new, _, old)| old.filter(|_| new == path));
        if let Some(old_path) = old_path {
            stdout = run(&["--patch"], &[old_path, path]).await?;
        }
    }
    if plan.include_untracked {
        for file in untracked_files(&repo, path).await? {
            stdout.extend_from_slice(&file.diff);
        }
    }
    Ok(stdout)
}

pub fn spec_to_diff_args(rev: &str) -> (&'static str, Vec<String>) {
    base_diff_extras(rev)
}

async fn resolve_blob_rev(rev: &str, repo: &str) -> Result<String, BackendError> {
    let Some((base, head)) = rev.split_once("...") else {
        return Ok(rev.to_string());
    };
    let base = if base.is_empty() { "HEAD" } else { base };
    let head = if head.is_empty() { "HEAD" } else { head };
    let output = tokio::process::Command::new("git")
        .current_dir(PathBuf::from(repo))
        .args(["merge-base", "--end-of-options", base, head])
        .output()
        .await
        .map_err(|e| BackendError::Internal(format!("git failed: {e}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(BackendError::NotFound(format!(
            "git merge-base {base} {head}: {stderr}"
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

pub async fn blob_text(rev: &str, repo: &str, path: &str) -> Result<Vec<u8>, BackendError> {
    repository_path(repo)?;
    validate_revision(rev)?;
    validate_file_path(path)?;
    let rev = resolve_blob_rev(rev, repo).await?;
    let target = format!("{rev}:{path}");
    let output = tokio::process::Command::new("git")
        .current_dir(PathBuf::from(repo))
        // The missing-path checks below match untranslated messages.
        .env("LC_ALL", "C")
        .args(["cat-file", "blob", &target])
        .output()
        .await
        .map_err(|e| BackendError::Internal(format!("git failed: {e}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        // Treat "added file at parent rev" and similar missing-path cases as an
        // empty blob so the diff library can render added/deleted files without
        // a console-spamming 404.
        if stderr.contains("does not exist in")
            || stderr.contains("exists on disk, but not in")
            || stderr.contains("path '")
        {
            return Ok(Vec::new());
        }
        return Err(BackendError::NotFound(format!(
            "git cat-file {target}: {stderr}"
        )));
    }
    Ok(output.stdout)
}

pub async fn watcher_for(repo: &str) -> Result<broadcast::Sender<String>, String> {
    Ok(ensure_watcher(PathBuf::from(resolve_repo(repo).await?)))
}

pub fn register_stdin_patch(patch: Vec<u8>) -> String {
    let id = hash_hex(&patch);
    stdin_patches().lock().unwrap().insert(id.clone(), patch);
    id
}

fn stdin_patches() -> &'static Mutex<HashMap<String, Vec<u8>>> {
    static PATCHES: OnceLock<Mutex<HashMap<String, Vec<u8>>>> = OnceLock::new();
    PATCHES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn get_stdin_patch(id: &str) -> Result<Vec<u8>, BackendError> {
    stdin_patches()
        .lock()
        .unwrap()
        .get(id)
        .cloned()
        .ok_or_else(|| BackendError::NotFound(format!("patch not found: {id}")))
}

fn files_from_patch(id: &str) -> Result<Vec<FileEntry>, String> {
    let patch = get_stdin_patch(id).map_err(backend_error_text)?;
    let text = String::from_utf8_lossy(&patch);
    let visible = count_visible_lines_per_file(&text);
    let entries = patch_entries(&patch);
    Ok(entries
        .into_iter()
        .map(|entry| {
            let (vis_u, vis_s) = visible
                .get(&entry.path)
                .map(|v| (v.unified, v.split))
                .unwrap_or((0, 0));
            FileEntry {
                path: entry.path,
                old_path: entry.old_path,
                status: entry.status,
                additions: entry.additions,
                deletions: entry.deletions,
                visible_lines: vis_u,
                visible_lines_split: vis_s,
            }
        })
        .collect())
}

fn patch_entries(diff: &[u8]) -> Vec<PatchEntry> {
    let mut entries = Vec::new();
    let mut current: Option<PatchEntry> = None;
    let mut in_hunk = false;
    let mut cursor = HunkCursor::default();
    let mut offset = 0;
    for bytes in diff.split_inclusive(|&b| b == b'\n') {
        let line = String::from_utf8_lossy(bytes);
        let line = line.trim_end_matches(['\n', '\r']);
        if let Some(rest) = line.strip_prefix("diff --git ") {
            if let Some(mut entry) = current.take() {
                entry.bytes.end = offset;
                if !entry.path.is_empty() {
                    entries.push(entry);
                }
            }
            current = Some(PatchEntry {
                path: parse_diff_git_new_path(rest).unwrap_or_default(),
                old_path: None,
                status: "modified".into(),
                additions: 0,
                deletions: 0,
                bytes: offset..diff.len(),
            });
            in_hunk = false;
        } else if let Some(entry) = &mut current {
            if line.starts_with("@@") {
                in_hunk = true;
                cursor = HunkCursor::from_header(line);
            } else if in_hunk {
                match cursor.advance(line) {
                    Some(HunkLine::Addition) => entry.additions += 1,
                    Some(HunkLine::Deletion) => entry.deletions += 1,
                    _ => {}
                }
            } else {
                if let Some(path) = patch_metadata_path(line) {
                    entry.path = path.unwrap_or_default();
                }
                if let Some(path) = line
                    .strip_prefix("rename from ")
                    .or_else(|| line.strip_prefix("copy from "))
                {
                    entry.old_path = parse_git_path(path);
                }
                if line.starts_with("new file mode ") {
                    entry.status = "added".into();
                } else if line.starts_with("deleted file mode ") {
                    entry.status = "deleted".into();
                } else if line.starts_with("rename to ") {
                    entry.status = "renamed".into();
                } else if line.starts_with("copy to ") {
                    entry.status = "copied".into();
                }
            }
        }
        offset += bytes.len();
    }
    if let Some(entry) = current.filter(|entry| !entry.path.is_empty()) {
        entries.push(entry);
    }
    entries
}

async fn diff_handler(AxumQuery(params): AxumQuery<DiffParams>) -> Response {
    let rev = params.rev.unwrap_or_else(|| "HEAD".to_string());
    let ignore_ws = matches!(params.w.as_deref(), Some("1") | Some("true"));
    let result = if let Some(patch) = params.patch.as_deref() {
        patch_text(patch, params.path.as_deref())
    } else if let Some(repo) = params.repo.as_deref() {
        diff_text(&rev, repo, params.path.as_deref(), ignore_ws).await
    } else {
        Err(BackendError::BadRequest("repo or patch is required".into()))
    };
    match result {
        Ok(out) => ([(header::CONTENT_TYPE, "text/x-diff; charset=utf-8")], out).into_response(),
        Err(BackendError::Internal(msg)) => {
            (StatusCode::INTERNAL_SERVER_ERROR, msg).into_response()
        }
        Err(BackendError::BadRequest(msg)) => (StatusCode::BAD_REQUEST, msg).into_response(),
        Err(BackendError::NotFound(msg)) => (StatusCode::NOT_FOUND, msg).into_response(),
    }
}

async fn blob_handler(AxumQuery(params): AxumQuery<BlobParams>) -> Response {
    if params.patch.is_some() {
        return (
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            Vec::new(),
        )
            .into_response();
    }
    let Some(repo) = params.repo else {
        return (StatusCode::BAD_REQUEST, "repo is required").into_response();
    };
    match blob_text(&params.rev, &repo, &params.path).await {
        Ok(out) => ([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], out).into_response(),
        Err(BackendError::Internal(msg)) => {
            (StatusCode::INTERNAL_SERVER_ERROR, msg).into_response()
        }
        Err(BackendError::BadRequest(msg)) => (StatusCode::BAD_REQUEST, msg).into_response(),
        Err(BackendError::NotFound(msg)) => (StatusCode::NOT_FOUND, msg).into_response(),
    }
}

fn patch_text(id: &str, path: Option<&str>) -> Result<Vec<u8>, BackendError> {
    let patch = get_stdin_patch(id)?;
    let Some(path) = path else {
        return Ok(patch);
    };
    Ok(patch_entries(&patch)
        .into_iter()
        .filter(|entry| entry.path == path)
        .flat_map(|entry| patch[entry.bytes].iter().copied())
        .collect())
}

#[derive(Deserialize)]
struct EventsParams {
    repo: String,
}

fn watchers() -> &'static Mutex<HashMap<PathBuf, broadcast::Sender<String>>> {
    static WATCHERS: OnceLock<Mutex<HashMap<PathBuf, broadcast::Sender<String>>>> = OnceLock::new();
    WATCHERS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn ensure_watcher(repo: PathBuf) -> broadcast::Sender<String> {
    let mut map = watchers().lock().unwrap();
    if let Some(tx) = map.get(&repo) {
        return tx.clone();
    }
    let (tx, _) = broadcast::channel::<String>(32);
    // Without a watcher the caller holds the only sender, so its event stream
    // ends and the browser reconnects, which tries again.
    if spawn_watcher(tx.clone(), repo.clone(), WATCH_WINDOW) {
        map.insert(repo, tx.clone());
    }
    tx
}

async fn events_handler(
    AxumQuery(p): AxumQuery<EventsParams>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, (StatusCode, String)> {
    let tx = watcher_for(&p.repo)
        .await
        .map_err(|err| (StatusCode::BAD_REQUEST, err))?;
    let rx = tx.subscribe();
    let stream = BroadcastStream::new(rx).filter_map(|msg| match msg {
        Ok(payload) => Some(Ok(Event::default().data(payload))),
        Err(_) => None,
    });
    Ok(Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(15))))
}

#[derive(RustEmbed)]
#[folder = "$OUT_DIR/dist/"]
struct Assets;

fn asset_response(path: &str) -> Option<Response> {
    let asset = Assets::get(path)?;
    let body = Body::from(asset.data.into_owned());
    let mime = mime_guess::from_path(path)
        .first_or_octet_stream()
        .to_string();
    Response::builder()
        .header(header::CONTENT_TYPE, mime)
        .body(body)
        .ok()
}

async fn static_handler(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    if path.starts_with("api/") {
        return StatusCode::NOT_FOUND.into_response();
    }
    let path = if path.is_empty() { "index.html" } else { path };
    asset_response(path)
        .or_else(|| asset_response("index.html"))
        .unwrap_or_else(|| StatusCode::NOT_FOUND.into_response())
}

fn build_router(schema: AppSchema) -> Router {
    Router::new()
        .route(
            "/api/graphql",
            post(graphql_handler).layer(from_fn(reject_cross_site)),
        )
        .route("/api/diff", get(diff_handler))
        .route("/api/blob", get(blob_handler))
        .route("/api/events", get(events_handler))
        .route_layer(from_fn(reject_foreign_host))
        .fallback(static_handler)
        .layer(Extension(schema))
        .layer(CompressionLayer::new().gzip(true))
        .layer(
            CorsLayer::new()
                // The bundled UI is same-origin. Only the documented
                // portless dev frontend needs cross-origin API access.
                .allow_origin(DEV_ORIGINS.map(axum::http::HeaderValue::from_static))
                .allow_headers(Any)
                .allow_methods(Any),
        )
}

struct RepoIgnore {
    repo: PathBuf,
    /// Sorted from shallowest to deepest, so deeper rules override shallower ones.
    rules: Vec<(PathBuf, Gitignore)>,
    global: Gitignore,
}

/// Ignore rules shared by the notify callback and the emit loop.
struct WatchRules {
    ignore: RepoIgnore,
    /// Files already found to be ignored. Their events cost one lookup and are
    /// not charged to `WATCH_RELEVANCE_BUDGET`, so a busy log file cannot hide
    /// edits to other files.
    ignored: HashSet<PathBuf>,
}

impl WatchRules {
    fn load(repo: &Path) -> Self {
        Self {
            ignore: RepoIgnore::load(repo),
            ignored: HashSet::new(),
        }
    }
}

impl RepoIgnore {
    fn load(repo: &Path) -> Self {
        let mut rules: Vec<(PathBuf, Gitignore)> = Vec::new();

        let mut root_b = GitignoreBuilder::new(repo);
        let _ = root_b.add(repo.join(".gitignore"));
        let _ = root_b.add(repo.join(".git/info/exclude"));
        if let Ok(gi) = root_b.build() {
            rules.push((repo.to_owned(), gi));
        }

        for entry in ignore::WalkBuilder::new(repo)
            .standard_filters(true)
            .hidden(false)
            .build()
            .flatten()
        {
            if entry.file_name() != ".gitignore" {
                continue;
            }
            let path = entry.path();
            let dir = match path.parent() {
                Some(d) => d.to_owned(),
                None => continue,
            };
            if dir == *repo {
                continue;
            }
            let mut b = GitignoreBuilder::new(&dir);
            let _ = b.add(path);
            if let Ok(gi) = b.build() {
                rules.push((dir, gi));
            }
        }
        rules.sort_by_key(|(d, _)| d.components().count());

        let (global, _) = Gitignore::global();

        Self {
            repo: repo.to_owned(),
            rules,
            global,
        }
    }

    fn is_ignored(&self, path: &Path, is_dir: bool) -> bool {
        let mut last: Match<&ignore::gitignore::Glob> = Match::None;
        for (dir, gi) in &self.rules {
            if path.starts_with(dir) {
                let m = gi.matched_path_or_any_parents(path, is_dir);
                if !m.is_none() {
                    last = m;
                }
            }
        }
        if !last.is_none() {
            return last.is_ignore();
        }
        if let Ok(rel) = path.strip_prefix(&self.repo) {
            self.global
                .matched_path_or_any_parents(rel, is_dir)
                .is_ignore()
        } else {
            false
        }
    }
}

/// True when a changed path is a git-relevant file (not under `.git/`, not a
/// directory, not gitignored). Cheap enough for the event hot path as long as
/// the caller bounds how often it is invoked (see the flood guard below).
fn is_relevant_change(ig: &RepoIgnore, path: &Path) -> bool {
    let s = path.to_string_lossy();
    if s.contains("/.git/") || s.ends_with("/.git") {
        return false;
    }
    !path.is_dir() && !ig.is_ignored(path, false)
}

fn unignored_dirs(root: &Path) -> Vec<PathBuf> {
    ignore::WalkBuilder::new(root)
        .standard_filters(true)
        .hidden(false)
        .filter_entry(|e| e.file_name() != ".git")
        .build()
        .flatten()
        .filter(|e| e.file_type().is_some_and(|t| t.is_dir()))
        .map(|e| e.into_path())
        .collect()
}

/// How long we coalesce filesystem events before emitting a single "changed".
const WATCH_WINDOW: Duration = Duration::from_secs(2);

/// More than this many raw inotify events inside one window means a watched
/// directory is being rewritten in a hot loop (a build artifact, log file, or
/// temp file that slipped past gitignore). The kernel hands every event to the
/// notify reader thread, so reacting to each one pins a CPU core for no
/// user-visible benefit. Instead we unwatch the offending directory once and
/// log it. This is the guard against the "sa pegs 240% CPU for hours" runaway.
const WATCH_FLOOD: u64 = 4000;

/// Past this many gitignore checks in a window we stop doing them and report a
/// change without knowing whether one is relevant. Keeps the notify reader
/// callback O(1) under a storm so it can't burn a core on relevance checks, and
/// never loses an edit; the frontend ignores a report that changes nothing.
const WATCH_RELEVANCE_BUDGET: u64 = 64;

/// Bound on the memory for `WatchRules::ignored`.
const WATCH_IGNORED_MAX: usize = 4096;

/// Access events are left out: Git and the backend read the files they compare,
/// so every review would report a change and refresh itself again.
fn new_watcher(
    handler: impl FnMut(notify::Result<FsEvent>) + Send + 'static,
) -> notify::Result<RecommendedWatcher> {
    RecommendedWatcher::new(
        handler,
        Config::default().with_event_kinds(EventKindMask::CORE),
    )
}

/// Watch the files that `git_state` depends on. Works for linked worktrees,
/// whose HEAD and index live apart from the shared refs.
fn watch_git_dir(repo: &Path, dirty: Arc<AtomicBool>) -> Option<RecommendedWatcher> {
    let output = std::process::Command::new("git")
        .current_dir(repo)
        .args(["rev-parse", "--absolute-git-dir", "--git-common-dir"])
        .output()
        .ok()?;
    let output = String::from_utf8(output.stdout).ok()?;
    let mut lines = output.lines();
    let git_dir = PathBuf::from(lines.next()?);
    let common_dir = repo.join(lines.next()?).canonicalize().ok()?;
    let mut watcher = new_watcher(move |_| dirty.store(true, Ordering::Relaxed))
        .inspect_err(|e| eprintln!("failed to create git watcher for {}: {e}", repo.display()))
        .ok()?;
    let mut targets = vec![
        (git_dir.clone(), RecursiveMode::NonRecursive),
        (common_dir.join("refs"), RecursiveMode::Recursive),
    ];
    if common_dir != git_dir {
        targets.push((common_dir.clone(), RecursiveMode::NonRecursive));
    }
    let reftable = common_dir.join("reftable");
    if reftable.is_dir() {
        targets.push((reftable, RecursiveMode::NonRecursive));
    }
    for (path, mode) in targets {
        if let Err(e) = watcher.watch(&path, mode) {
            eprintln!("watch failed for {}: {e}", path.display());
        }
    }
    Some(watcher)
}

/// Fingerprint of HEAD, the refs and the staged content. Git also rewrites the
/// index only to refresh its stat cache, even for our own `git diff`. That
/// leaves the fingerprint as it was, so it does not count as a change.
fn git_state(repo: &Path) -> u64 {
    let mut hasher = FnvHasher::new();
    for args in [
        &["rev-parse", "--verify", "--quiet", "HEAD"][..],
        &["for-each-ref", "--format=%(objectname) %(refname)"],
        &["ls-files", "--stage", "-z"],
    ] {
        if let Ok(output) = std::process::Command::new("git")
            .current_dir(repo)
            .args(args)
            .output()
        {
            hasher.update(&output.stdout);
        }
        hasher.update(b"\0");
    }
    hasher.finish()
}

/// Returns false when the watcher cannot be created.
fn spawn_watcher(tx: broadcast::Sender<String>, root: PathBuf, window: Duration) -> bool {
    // Consulted by the notify reader thread, replaced by our emit loop.
    let rules = Arc::new(Mutex::new(WatchRules::load(&root)));
    // Set by the reader thread when a `.gitignore` changes.
    let rules_dirty = Arc::new(AtomicBool::new(false));
    // Set by the reader thread when a relevant change is seen; drained once per
    // window by the emit loop. A flood of events collapses to a single store.
    let dirty = Arc::new(AtomicBool::new(false));
    // Raw event tally for the current window, used only by the flood guard.
    let event_count = Arc::new(AtomicU64::new(0));
    // A representative path sampled early in each window, so when the flood
    // guard trips we know which directory to unwatch.
    let sample = Arc::new(Mutex::new(Option::<PathBuf>::None));
    // Newly created directories to extend NonRecursive watches onto. Low volume
    // (only dir-create events), processed off the hot path in the emit loop.
    let (newdir_tx, newdir_rx) = std::sync::mpsc::channel::<PathBuf>();

    // Gitignore checks in the current window.
    let checks = Arc::new(AtomicU64::new(0));

    let cb_rules = rules.clone();
    let cb_rules_dirty = rules_dirty.clone();
    let cb_checks = checks.clone();
    let cb_dirty = dirty.clone();
    let cb_count = event_count.clone();
    let cb_sample = sample.clone();

    let mut watcher = match new_watcher(move |res| {
        let Ok(event) = res else { return };
        let n = cb_count.fetch_add(1, Ordering::Relaxed);

        if matches!(event.kind, EventKind::Create(CreateKind::Folder)) {
            for p in &event.paths {
                let _ = newdir_tx.send(p.clone());
            }
        }

        if event
            .paths
            .iter()
            .any(|p| p.file_name().is_some_and(|name| name == ".gitignore"))
        {
            cb_rules_dirty.store(true, Ordering::Relaxed);
        }

        // Once we've decided to emit this window, every further event is a
        // few comparisons above plus this load: no syscalls, no allocation, no
        // gitignore matching.
        if cb_dirty.load(Ordering::Relaxed) {
            return;
        }

        if n < 4 {
            if let (Some(p), Ok(mut s)) = (event.paths.first(), cb_sample.lock()) {
                *s = Some(p.clone());
            }
        }

        let mut rules = cb_rules.lock().unwrap();
        for path in &event.paths {
            if rules.ignored.contains(path) {
                continue;
            }
            if cb_checks.fetch_add(1, Ordering::Relaxed) >= WATCH_RELEVANCE_BUDGET
                || is_relevant_change(&rules.ignore, path)
            {
                cb_dirty.store(true, Ordering::Relaxed);
                return;
            }
            if !path.is_dir() && rules.ignored.len() < WATCH_IGNORED_MAX {
                rules.ignored.insert(path.clone());
            }
        }
    }) {
        Ok(w) => w,
        Err(e) => {
            eprintln!("failed to create watcher for {}: {e}", root.display());
            return false;
        }
    };

    std::thread::spawn(move || {
        let mut state = git_state(&root);
        // Starts dirty to notice a change made before the watch was in place.
        let git_dirty = Arc::new(AtomicBool::new(true));
        let _git_watcher = watch_git_dir(&root, git_dirty.clone());

        let dirs = unignored_dirs(&root);
        eprintln!("watching {} ({} dirs)", root.display(), dirs.len());
        for dir in &dirs {
            if let Err(e) = watcher.watch(dir, RecursiveMode::NonRecursive) {
                eprintln!("watch failed for {}: {e}", dir.display());
            }
        }

        loop {
            std::thread::sleep(window);

            if rules_dirty.swap(false, Ordering::Relaxed) {
                let next = WatchRules::load(&root);
                *rules.lock().unwrap() = next;
                // Directories that are no longer ignored need a watch.
                for dir in unignored_dirs(&root) {
                    let _ = watcher.watch(&dir, RecursiveMode::NonRecursive);
                }
            }

            // Extend watches onto directories created since the last window.
            while let Ok(p) = newdir_rx.try_recv() {
                if p.is_dir() && !rules.lock().unwrap().ignore.is_ignored(&p, true) {
                    for d in unignored_dirs(&p) {
                        let _ = watcher.watch(&d, RecursiveMode::NonRecursive);
                    }
                }
            }

            let count = event_count.swap(0, Ordering::Relaxed);
            if count >= WATCH_FLOOD {
                let culprit = sample.lock().ok().and_then(|mut s| s.take());
                let dir = culprit.and_then(|p| {
                    if p.is_dir() {
                        Some(p)
                    } else {
                        p.parent().map(Path::to_owned)
                    }
                });
                if let Some(dir) = dir {
                    let _ = watcher.unwatch(&dir);
                    eprintln!(
                        "watch flood: {count} events in {}s from {}; unwatched to protect CPU",
                        window.as_secs(),
                        dir.display()
                    );
                }
            }

            checks.store(0, Ordering::Relaxed);
            let mut changed = dirty.swap(false, Ordering::Relaxed);
            if git_dirty.swap(false, Ordering::Relaxed) {
                let next = git_state(&root);
                changed |= next != state;
                state = next;
            }
            if changed {
                let _ = tx.send("changed".to_string());
            }
        }
    });
    true
}

pub async fn run_on_port_with_callback<F>(
    port: Option<u16>,
    on_bound: F,
) -> Result<(), Box<dyn std::error::Error>>
where
    F: FnOnce(u16),
{
    run_with_port(port, on_bound).await
}

async fn run_with_port<F>(port: Option<u16>, on_bound: F) -> Result<(), Box<dyn std::error::Error>>
where
    F: FnOnce(u16),
{
    let schema = build_schema();
    let app = build_router(schema);
    let port: u16 = port.unwrap_or_else(|| {
        let Ok(value) = std::env::var("PORT") else {
            return 0;
        };
        value.trim().parse().unwrap_or_else(|_| {
            if !value.trim().is_empty() {
                eprintln!("ignoring invalid PORT {value:?}; using a dynamic port");
            }
            0
        })
    });
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let listener = TcpListener::bind(addr).await?;
    let bound = listener.local_addr()?;
    on_bound(bound.port());
    axum::serve(listener, app).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn count(diff: &str, path: &str) -> VisibleLines {
        *count_visible_lines_per_file(diff)
            .get(path)
            .unwrap_or_else(|| panic!("path {path} not in diff"))
    }

    fn args(rev: &str) -> (&'static str, Vec<String>) {
        spec_to_diff_args(rev)
    }

    fn plan(rev: &str) -> DiffPlan {
        base_diff_plan(rev)
    }

    #[test]
    fn diff_spec_maps_single_rev_to_first_parent_show() {
        assert_eq!(
            args("HEAD"),
            (
                "show",
                vec![
                    "--format=".to_string(),
                    "-m".to_string(),
                    "--first-parent".to_string(),
                    "HEAD".to_string()
                ]
            )
        );
    }

    #[test]
    fn diff_spec_keeps_two_dot_range() {
        assert_eq!(
            args("main..feature"),
            ("diff", vec!["main..feature".to_string()])
        );
    }

    #[test]
    fn diff_spec_keeps_three_dot_range() {
        assert_eq!(
            args("HEAD~3...HEAD"),
            ("diff", vec!["HEAD~3...HEAD".to_string()])
        );
    }

    #[test]
    fn diff_spec_maps_working_and_staging() {
        assert_eq!(args("working"), ("diff", vec!["HEAD".to_string()]));
        assert_eq!(
            args("staging"),
            ("diff", vec!["--cached".to_string(), "HEAD".to_string()])
        );
        assert!(plan("working").include_untracked);
        assert!(!plan("staging").include_untracked);
    }

    #[test]
    fn diff_spec_maps_pseudo_ranges() {
        assert_eq!(args("HEAD..working"), ("diff", vec!["HEAD".to_string()]));
        assert_eq!(
            args("HEAD..staging"),
            ("diff", vec!["--cached".to_string(), "HEAD".to_string()])
        );
        assert_eq!(args("staging..working"), ("diff", vec![]));
        assert!(plan("HEAD..working").include_untracked);
        assert!(plan("staging..working").include_untracked);
    }

    #[test]
    fn untracked_text_diff_renders_added_file() {
        let diff =
            String::from_utf8(render_untracked_diff("new.txt", b"one\ntwo\n", "100644")).unwrap();
        assert!(diff.contains("diff --git a/new.txt b/new.txt"));
        assert!(diff.contains("new file mode 100644"));
        assert!(diff.contains("@@ -0,0 +1,2 @@"));
        assert!(diff.contains("+one\n+two\n"));
    }

    #[test]
    fn patch_entries_parse_statuses_and_counts() {
        let diff = "\
diff --git a/a.txt b/a.txt
new file mode 100644
@@ -0,0 +1,2 @@
+one
+two
diff --git a/b.txt b/b.txt
deleted file mode 100644
@@ -1,2 +0,0 @@
-one
-two
diff --git a/c.txt b/d.txt
similarity index 100%
rename from c.txt
rename to d.txt
@@ -1,1 +1,1 @@
-old
+new
";
        let entries = patch_entries(diff.as_bytes());
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].path, "a.txt");
        assert_eq!(entries[0].status, "added");
        assert_eq!(entries[0].additions, 2);
        assert_eq!(entries[0].deletions, 0);
        assert_eq!(entries[1].path, "b.txt");
        assert_eq!(entries[1].status, "deleted");
        assert_eq!(entries[1].additions, 0);
        assert_eq!(entries[1].deletions, 2);
        assert_eq!(entries[2].path, "d.txt");
        assert_eq!(entries[2].status, "renamed");
        assert_eq!(entries[2].old_path.as_deref(), Some("c.txt"));
        assert_eq!(entries[2].additions, 1);
        assert_eq!(entries[2].deletions, 1);
    }

    #[test]
    fn paired_change_group_collapses_in_split_mode() {
        // One hunk, 1 deletion immediately followed by 1 addition. Pierre
        // pairs them onto a single visual row in split mode, so split count
        // must be smaller than unified. This is the invariant that the
        // "gap between files" regression keeps tripping over.
        let diff = "\
diff --git a/a b/a
@@ -1,2 +1,2 @@
-old
+new
 context
";
        let v = count(diff, "a");
        assert_eq!(v.unified, 4, "1 hunk + 3 body lines");
        assert_eq!(v.split, 3, "1 hunk + max(1,1) paired + 1 context");
    }

    #[test]
    fn unmatched_add_in_change_group_takes_its_own_row_in_split() {
        // 1 deletion, then 2 additions, with no interleaved context. Pierre
        // stacks the pair onto one row and the unmatched extra add cascades
        // onto its own row, so split body = max(2, 1) = 2.
        let diff = "\
diff --git a/b b/b
@@ -1,1 +1,2 @@
-old
+new1
+new2
";
        let v = count(diff, "b");
        assert_eq!(v.unified, 4, "1 hunk + 3 body lines");
        assert_eq!(v.split, 3, "1 hunk + max(2,1)");
    }

    #[test]
    fn pure_addition_split_equals_unified() {
        // No deletions, no pairing. Split and unified must match.
        let diff = "\
diff --git a/c b/c
@@ -0,0 +1,3 @@
+a
+b
+c
";
        let v = count(diff, "c");
        assert_eq!(v.unified, 4);
        assert_eq!(v.split, 4);
    }

    #[test]
    fn context_only_split_equals_unified() {
        let diff = "\
diff --git a/d b/d
@@ -1,3 +1,3 @@
 x
 y
 z
";
        let v = count(diff, "d");
        assert_eq!(v.unified, 4);
        assert_eq!(v.split, 4);
    }

    #[test]
    fn multiple_hunks_separate_change_groups() {
        // Two hunks, each with its own paired change. The group flush must
        // happen at each hunk boundary so split body sums per-group max.
        let diff = "\
diff --git a/e b/e
@@ -1,2 +1,2 @@
-a
+b
@@ -10,2 +10,2 @@
-c
+d
";
        let v = count(diff, "e");
        assert_eq!(v.unified, 6, "2 hunk headers + 4 body");
        assert_eq!(v.split, 4, "2 hunk headers + max(1,1) twice");
    }

    #[test]
    fn split_count_never_exceeds_unified() {
        // Invariant: split mode collapses pairs, so split <= unified for any
        // diff. This is the cheapest guard against overestimating the
        // split-mode reservation, which is what produces the gap.
        let diffs = [
            "\
diff --git a/f b/f
@@ -1,5 +1,5 @@
-a
-b
-c
+x
+y
+z
 ctx
",
            "\
diff --git a/g b/g
@@ -1,1 +1,4 @@
+a
+b
+c
+d
",
            "\
diff --git a/h b/h
@@ -1,4 +1,1 @@
-a
-b
-c
-d
",
        ];
        for diff in diffs {
            for (_, v) in count_visible_lines_per_file(diff) {
                assert!(
                    v.split <= v.unified,
                    "split ({}) > unified ({})",
                    v.split,
                    v.unified
                );
            }
        }
    }

    #[derive(Debug)]
    struct TestRepo(PathBuf);

    impl TestRepo {
        fn new() -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let id = SEQ.fetch_add(1, Ordering::Relaxed);
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let dir =
                std::env::temp_dir().join(format!("sa-test-{}-{nanos}-{id}", std::process::id()));
            std::fs::create_dir(&dir).unwrap();
            let repo = Self(dir.canonicalize().unwrap());
            repo.git(&[
                "init",
                "--initial-branch=main",
                "--object-format=sha1",
                "--quiet",
            ]);
            repo.git(&["config", "user.name", "Synthetic Author"]);
            repo.git(&["config", "user.email", "author@example.invalid"]);
            repo.git(&["config", "commit.gpgSign", "false"]);
            repo.git(&["config", "core.hooksPath", ".git/no-test-hooks"]);
            repo
        }

        fn git(&self, args: &[&str]) {
            let output = std::process::Command::new("git")
                .current_dir(&self.0)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "")
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }

        fn write(&self, path: &str, data: &[u8]) {
            let loc = self.0.join(path);
            std::fs::create_dir_all(loc.parent().unwrap()).unwrap();
            std::fs::write(loc, data).unwrap();
        }

        fn path(&self) -> &str {
            self.0.to_str().unwrap()
        }

        async fn query(&self, query: &str, rev: &str) -> serde_json::Value {
            let response = build_schema()
                .execute(async_graphql::Request::new(query).variables(
                    async_graphql::Variables::from_json(
                        serde_json::json!({"repo": self.path(), "rev": rev}),
                    ),
                ))
                .await;
            assert!(response.errors.is_empty(), "{:?}", response.errors);
            response.data.into_json().unwrap()
        }

        async fn files(&self, rev: &str) -> Vec<serde_json::Value> {
            self.query(
                "query($repo:String!, $rev:String!) { files(repo:$repo, rev:$rev) { path oldPath status additions deletions visibleLines } }",
                rev,
            ).await["files"].as_array().unwrap().to_vec()
        }
    }

    impl Drop for TestRepo {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[tokio::test]
    async fn annotated_tag_reviews_the_tagged_commit() {
        let repo = TestRepo::new();
        repo.write("a.txt", b"one\n");
        repo.git(&["add", "."]);
        repo.git(&["commit", "-qm", "base"]);
        repo.write("a.txt", b"two\n");
        repo.write("b.txt", b"new\n");
        repo.git(&["add", "."]);
        repo.git(&["commit", "-qm", "needle"]);
        repo.git(&["config", "tag.gpgSign", "false"]);
        repo.git(&["tag", "-a", "v1", "-m", "release\tnotes"]);
        let expected = repo.files("HEAD").await;
        assert_eq!(expected[0]["additions"], 1);
        assert_eq!(expected[1]["status"], "added");
        assert_eq!(repo.files("v1").await, expected);
        assert_eq!(repo.files(":/needle").await, expected);
        let tag = diff_text("v1", repo.path(), None, false).await;
        assert!(tag.is_ok_and(|diff| diff.starts_with(b"diff --git ")));
    }

    #[tokio::test]
    async fn blob_missing_from_a_revision_is_empty() {
        let repo = TestRepo::new();
        repo.git(&["commit", "--allow-empty", "-qm", "base"]);
        repo.write("a.txt", b"one\n");
        repo.git(&["add", "."]);
        repo.git(&["commit", "-qm", "add"]);
        repo.git(&["rm", "-q", "--cached", "a.txt"]);
        let blob = |rev: &'static str, path: &'static str| blob_text(rev, repo.path(), path);
        assert!(blob("HEAD", "a.txt").await.is_ok_and(|b| b == b"one\n"));
        assert!(blob("HEAD^", "a.txt").await.is_ok_and(|b| b.is_empty()));
        assert!(blob("HEAD", "gone.txt").await.is_ok_and(|b| b.is_empty()));
        assert!(matches!(
            blob("missing", "a.txt").await,
            Err(BackendError::NotFound(_))
        ));
    }

    #[tokio::test]
    async fn ignoring_whitespace_hides_whitespace_only_files() {
        let repo = TestRepo::new();
        repo.git(&["config", "core.fileMode", "true"]);
        for path in ["indent.txt", "mode.sh", "old.txt", "text.txt"] {
            repo.write(path, format!("{path}\nsecond\nthird\n").as_bytes());
        }
        repo.write("image.bin", b"\0one");
        repo.git(&["add", "."]);
        repo.git(&["commit", "-qm", "base"]);
        repo.write("indent.txt", b"indent.txt\n  second\nthird\n");
        repo.write("text.txt", b"text.txt\nchanged\nthird\n");
        repo.write("image.bin", b"\0two");
        repo.git(&["mv", "old.txt", "new.txt"]);
        repo.git(&["update-index", "--chmod=+x", "mode.sh"]);
        repo.git(&["add", "indent.txt", "text.txt", "image.bin"]);
        let response = repo
            .query(
                "query($repo:String!, $rev:String!) { files(repo:$repo, rev:$rev, w:true) { path } }",
                "staging",
            )
            .await;
        let paths: Vec<_> = response["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|file| file["path"].as_str().unwrap())
            .collect();
        assert_eq!(paths, ["image.bin", "mode.sh", "new.txt", "text.txt"]);
        assert_eq!(repo.files("staging").await.len(), 5);
    }

    #[tokio::test]
    async fn branches_omit_the_remote_head_pointer() {
        let repo = TestRepo::new();
        repo.git(&["commit", "--allow-empty", "-qm", "base"]);
        repo.git(&["branch", "topic/HEAD"]);
        repo.git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
        repo.git(&[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ]);
        let response = repo
            .query(
                "query($repo:String!) { branches(repo:$repo) { name isCurrent } }",
                "HEAD",
            )
            .await;
        assert_eq!(
            response["branches"],
            serde_json::json!([
                {"name": "main", "isCurrent": true},
                {"name": "topic/HEAD", "isCurrent": false},
                {"name": "origin/main", "isCurrent": false},
            ])
        );
    }

    #[tokio::test]
    async fn unknown_revision_reports_the_git_message() {
        let repo = TestRepo::new();
        repo.git(&["commit", "--allow-empty", "-qm", "base"]);
        let request = async_graphql::Request::new(
            "query($repo:String!) { files(repo:$repo, rev:\"missing\") { path } }",
        )
        .variables(async_graphql::Variables::from_json(
            serde_json::json!({"repo": repo.path()}),
        ));
        let response = build_schema().execute(request).await;
        assert!(
            response.errors[0].message.contains("missing'"),
            "{:?}",
            response.errors
        );
    }

    #[test]
    fn format_patch_signature_is_not_a_deletion() {
        let patch = "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1,3 +1,3 @@\n one\n\n-two\n+2\n-- \n2.43.0\n\n";
        let entries = patch_entries(patch.as_bytes());
        assert_eq!((entries[0].additions, entries[0].deletions), (1, 1));
        let lines = count(patch, "a.txt");
        assert_eq!((lines.unified, lines.split), (5, 4));
    }

    #[test]
    fn cross_site_requests_are_limited_to_the_dev_frontend() {
        let headers = |pairs: &[(&'static str, &'static str)]| {
            pairs
                .iter()
                .map(|(name, value)| {
                    (
                        axum::http::HeaderName::from_static(name),
                        axum::http::HeaderValue::from_static(value),
                    )
                })
                .collect::<HeaderMap>()
        };
        let cross = ("sec-fetch-site", "cross-site");
        assert!(is_untrusted_cross_site(&headers(&[cross])));
        assert!(is_untrusted_cross_site(&headers(&[
            cross,
            ("origin", "https://example.com")
        ])));
        assert!(!is_untrusted_cross_site(&headers(&[
            cross,
            ("origin", "https://sa.localhost")
        ])));
        assert!(!is_untrusted_cross_site(&headers(&[(
            "sec-fetch-site",
            "same-origin"
        )])));
        assert!(!is_untrusted_cross_site(&headers(&[])));
    }

    #[cfg(unix)]
    #[test]
    fn atomic_write_keeps_symlinks_and_leaves_no_temporary_files() {
        let repo = TestRepo::new();
        repo.write("real/config.toml", b"old");
        let link = repo.0.join("config.toml");
        std::os::unix::fs::symlink("real/config.toml", &link).unwrap();
        write_atomic(&link, b"new").unwrap();
        assert!(link.symlink_metadata().unwrap().is_symlink());
        assert_eq!(std::fs::read(&link).unwrap(), b"new");
        assert_eq!(std::fs::read_dir(repo.0.join("real")).unwrap().count(), 1);
    }

    #[tokio::test]
    async fn unborn_repository_lists_working_and_staging_changes() {
        let repo = TestRepo::new();
        let data = repo
            .query(
                "query($repo:String!) { tree(repo:$repo) commits(repo:$repo) { sha } }",
                "HEAD",
            )
            .await;
        assert_eq!(data, serde_json::json!({"tree": [], "commits": []}));
        assert!(repo.files("HEAD").await.is_empty());
        assert!(repo.files("working").await.is_empty());
        repo.write("first.txt", b"staged\n");
        repo.git(&["add", "first.txt"]);
        repo.write("first.txt", b"staged\nunstaged\n");
        repo.write("second.txt", b"untracked\n");
        let staging = repo.files("staging").await;
        assert_eq!(staging.len(), 1);
        assert_eq!(staging[0]["additions"], 1);
        let working = repo.files("working").await;
        assert_eq!(working.len(), 2);
        assert_eq!(working[0]["additions"], 2);
        assert_eq!(working[1]["status"], "untracked");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn root_commit_handles_quoted_paths_binary_and_non_utf8_content() {
        let repo = TestRepo::new();
        let new_path = "dir b/odd\tname => tail ";
        repo.write(new_path, b"line \xff\n");
        repo.write("binary", b"\0\x01");
        // Construct a non-UTF-8 Unix filename without lossy conversion.
        use std::os::unix::ffi::OsStrExt;
        std::fs::write(
            repo.0.join(std::ffi::OsStr::from_bytes(b"invalid-\xff")),
            b"hidden\n",
        )
        .unwrap();
        repo.git(&["add", "--all"]);
        repo.git(&["commit", "--quiet", "-m", "Root \x1f subject"]);
        let files = repo.files("HEAD").await;
        assert_eq!(files.len(), 2);
        assert_eq!(files[0]["path"], "binary");
        assert_eq!(files[0]["additions"], 0);
        assert_eq!(files[1]["path"], new_path);
        assert_eq!(files[1]["visibleLines"], 2);
        let history = repo
            .query(
                "query($repo:String!) { commits(repo:$repo) { message author parents } }",
                "HEAD",
            )
            .await;
        assert_eq!(
            history["commits"][0],
            serde_json::json!({
                "message": "Root \x1f subject", "author": "Synthetic Author", "parents": [],
            })
        );
        let bytes = diff_text("HEAD", repo.path(), Some(new_path), false)
            .await
            .map_err(backend_error_text)
            .unwrap();
        assert!(bytes
            .windows(b"line \xff\n".len())
            .any(|chunk| chunk == b"line \xff\n"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn rename_and_literal_file_selection_preserve_git_paths() {
        let repo = TestRepo::new();
        repo.write("original.txt", b"one\ntwo\nthree\nfour\nfive\nsix\nseven\n");
        repo.write("bracket[1].txt", b"before\n");
        repo.write("bracket1.txt", b"before\n");
        repo.git(&["add", "--all"]);
        repo.git(&["commit", "--quiet", "-m", "Initial"]);
        let renamed = "dir b/renamed => literal.txt";
        std::fs::create_dir(repo.0.join("dir b")).unwrap();
        repo.git(&["mv", "original.txt", renamed]);
        repo.write(renamed, b"one\ntwo\nthree\nfour\nfive\nsix\nchanged\n");
        repo.write("bracket[1].txt", b"after\n");
        repo.write("bracket1.txt", b"after\n");
        repo.git(&["add", "--all"]);
        repo.git(&["commit", "--quiet", "-m", "Rename"]);
        for rev in ["HEAD^..HEAD", "HEAD^...HEAD"] {
            let files = repo.files(rev).await;
            assert_eq!(files.len(), 3);
            let file = files.iter().find(|f| f["path"] == renamed).unwrap();
            assert_eq!(file["status"], "renamed");
            assert_eq!(file["oldPath"], "original.txt");
            assert_eq!(file["additions"], 1);
            assert_eq!(file["deletions"], 1);
            assert!(file["visibleLines"].as_i64().unwrap() > 2);
            let rename = diff_text(rev, repo.path(), Some(renamed), false)
                .await
                .map_err(backend_error_text)
                .unwrap();
            let rename = String::from_utf8(rename).unwrap();
            assert!(rename.contains("rename from original.txt\n"), "{rename}");
            assert!(rename.contains("\n-seven\n+changed\n"), "{rename}");
            assert_eq!(rename.matches("diff --git ").count(), 1);
            let literal = diff_text(rev, repo.path(), Some("bracket[1].txt"), false)
                .await
                .map_err(backend_error_text)
                .unwrap();
            let literal = String::from_utf8(literal).unwrap();
            assert!(literal.contains("+++ b/bracket[1].txt"));
            assert!(!literal.contains("bracket1.txt"));
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn untracked_symlinks_review_the_link_itself() {
        let repo = TestRepo::new();
        repo.write("target.txt", b"this is the linked file, not the link\n");
        std::os::unix::fs::symlink("target.txt", repo.0.join("link.txt")).unwrap();
        let link = diff_text("working", repo.path(), Some("link.txt"), false)
            .await
            .map_err(backend_error_text)
            .unwrap();
        let link = String::from_utf8(link).unwrap();
        assert!(link.contains("new file mode 120000"));
        assert!(link.contains("+target.txt\n"));
        assert!(!link.contains("this is the linked file"));
    }

    #[test]
    fn selected_stdin_patch_preserves_crlf_and_invalid_utf8_bytes() {
        let patch = b"diff --git \"a/a\\tb\" \"b/a\\tb\"\r\nnew file mode 100644\r\n@@ -0,0 +1 @@\r\n+x\xff\r\n";
        let id = register_stdin_patch(patch.to_vec());
        assert_eq!(files_from_patch(&id).unwrap()[0].path, "a\tb");
        assert_eq!(
            patch_text(&id, Some("a\tb"))
                .map_err(backend_error_text)
                .unwrap(),
            patch
        );
    }

    #[test]
    fn revision_and_file_arguments_validate_independently() {
        assert!(validate_revision("HEAD~2...HEAD").is_ok());
        assert!(validate_revision("--stat").is_err());
        assert!(validate_revision("HEAD..-invalid").is_err());
        assert!(validate_file_path("nested/bracket[1].txt").is_ok());
        assert!(validate_file_path("/absolute").is_err());
        assert!(validate_file_path("nested/../not-a-canonical-file").is_err());
    }

    #[test]
    fn combined_diffs_count_rows_per_file() {
        let body = "@@@ -1,3 -1,4 +1,7 @@@ fn main() {\n  one\n++<<<<<<< HEAD\n +ours\n++=======\n+ theirs\n++>>>>>>> topic\n -gone\n  end\ntrailing\n";
        let diff = format!(
            "diff --cc a.txt\n--- a/a.txt\n+++ b/a.txt\n{body}diff --combined b.txt\n{body}"
        );
        for path in ["a.txt", "b.txt"] {
            let lines = count(&diff, path);
            assert_eq!((lines.unified, lines.split), (9, 8), "{path}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn signature_output_is_not_part_of_a_commit_diff() {
        use std::os::unix::fs::PermissionsExt;
        let repo = TestRepo::new();
        repo.write(
            ".git/gpg",
            b"#!/bin/sh\ncase \"$*\" in\n*--verify*) echo 'gpg: Good signature' >&2; echo '[GNUPG:] GOODSIG 1 x' ;;\n*) cat >/dev/null; echo '[GNUPG:] SIG_CREATED ' >&2; printf -- '-----BEGIN PGP SIGNATURE-----\\n\\nx\\n-----END PGP SIGNATURE-----\\n' ;;\nesac\n",
        );
        let gpg = repo.0.join(".git/gpg");
        std::fs::set_permissions(&gpg, std::fs::Permissions::from_mode(0o755)).unwrap();
        repo.git(&["config", "gpg.program", gpg.to_str().unwrap()]);
        repo.git(&["config", "log.showSignature", "true"]);
        repo.write("a.txt", b"one\n");
        repo.git(&["add", "a.txt"]);
        repo.git(&["commit", "-qSkey", "-m", "signed"]);
        assert_eq!(repo.files("HEAD").await[0]["additions"], 1);
        let diff = diff_text("HEAD", repo.path(), None, false).await;
        assert!(diff.is_ok_and(|diff| diff.starts_with(b"diff --git ")));
    }

    #[tokio::test]
    async fn subdirectory_selects_the_whole_repository() {
        let repo = TestRepo::new();
        repo.write("d/a.txt", b"one\n");
        repo.git(&["add", "."]);
        repo.git(&["commit", "-qm", "base"]);
        repo.write("d/a.txt", b"two\n");
        repo.write("d/new.txt", b"new\n");
        let dir = repo.0.join("d");
        let files = build_schema()
            .execute(
                async_graphql::Request::new(
                    "query($repo:String!) { files(repo:$repo, rev:\"working\") { path } }",
                )
                .variables(async_graphql::Variables::from_json(
                    serde_json::json!({ "repo": dir }),
                )),
            )
            .await;
        assert_eq!(
            files.data.into_json().unwrap(),
            serde_json::json!({"files": [{"path": "d/a.txt"}, {"path": "d/new.txt"}]})
        );
        let diff = diff_text("working", dir.to_str().unwrap(), Some("d/a.txt"), false).await;
        assert!(diff.is_ok_and(|diff| !diff.is_empty()));
        // A Git directory is not inside the work tree it belongs to.
        let bare = repo.0.join("bare.git");
        repo.git(&["init", "-q", "--bare", "bare.git"]);
        assert_eq!(top_level(bare.clone()), bare);
        assert_eq!(
            top_level("/no/such/path".into()),
            Path::new("/no/such/path")
        );
    }

    #[test]
    fn only_names_of_this_machine_are_local_hosts() {
        let local = |host| is_local_host(host, Some("https://sa.test:8443/x"));
        for host in [
            "127.0.0.1",
            "127.0.0.1:7801",
            "localhost:80",
            "LOCALHOST",
            "sa-api.localhost",
            "sa.test",
        ] {
            assert!(local(host), "{host}");
        }
        for host in [
            "evil.example:7801",
            "127.0.0.1.evil.example",
            "notlocalhost",
            "localhost.evil.example",
            "",
        ] {
            assert!(!local(host), "{host}");
        }
        assert!(!is_local_host("sa.test", None));
    }

    struct Watch(broadcast::Receiver<String>);

    impl Watch {
        const WINDOW: Duration = Duration::from_millis(100);

        async fn start(repo: &TestRepo) -> Self {
            let (tx, rx) = broadcast::channel(1024);
            assert!(spawn_watcher(tx, repo.0.clone(), Self::WINDOW));
            let mut watch = Self(rx);
            for i in 0..100 {
                repo.write("probe.txt", format!("{i}").as_bytes());
                if tokio::time::timeout(Self::WINDOW, watch.0.recv())
                    .await
                    .is_ok()
                {
                    watch.settle().await;
                    return watch;
                }
            }
            panic!("the watcher reports no change");
        }

        async fn settle(&mut self) {
            while self.changed_within(Self::WINDOW * 5).await {}
        }

        async fn changed_within(&mut self, limit: Duration) -> bool {
            tokio::time::timeout(limit, self.0.recv()).await.is_ok()
        }

        async fn assert_change(&mut self, what: &str) {
            assert!(self.changed_within(Duration::from_secs(10)).await, "{what}");
            self.settle().await;
        }

        async fn assert_quiet(&mut self, what: &str) {
            assert!(!self.changed_within(Self::WINDOW * 5).await, "{what}");
        }
    }

    #[tokio::test]
    async fn reviewing_changes_does_not_report_a_change() {
        let repo = TestRepo::new();
        repo.write("a.txt", b"one\n");
        repo.write("same.txt", b"same\n");
        repo.git(&["add", "."]);
        repo.git(&["commit", "-qm", "base"]);
        repo.write("a.txt", b"two\n");
        let mut watch = Watch::start(&repo).await;
        // Same content, new timestamp: `git diff` refreshes the index.
        repo.write("same.txt", b"same\n");
        watch.assert_change("write").await;
        for _ in 0..3 {
            assert_eq!(repo.files("working").await.len(), 2);
            std::fs::read(repo.0.join("a.txt")).unwrap();
            watch.assert_quiet("read").await;
        }
    }

    #[tokio::test]
    async fn git_only_changes_are_reported() {
        let repo = TestRepo::new();
        repo.write("a.txt", b"one\n");
        repo.git(&["add", "."]);
        repo.git(&["commit", "-qm", "base"]);
        let mut watch = Watch::start(&repo).await;
        repo.git(&["add", "probe.txt"]);
        watch.assert_change("add").await;
        repo.git(&["commit", "-qm", "staged"]);
        watch.assert_change("commit").await;
        repo.git(&["reset", "-q", "--soft", "HEAD^"]);
        watch.assert_change("reset").await;
        repo.git(&["update-ref", "refs/heads/new/topic", "HEAD"]);
        watch.assert_change("ref in a new directory").await;
        repo.git(&["status"]);
        watch.assert_quiet("status").await;
    }

    #[tokio::test]
    async fn linked_worktree_reports_its_own_commits() {
        let repo = TestRepo::new();
        repo.git(&["commit", "--allow-empty", "-qm", "base"]);
        repo.git(&["worktree", "add", "-q", ".git/linked", "-b", "topic"]);
        let linked = std::mem::ManuallyDrop::new(TestRepo(repo.0.join(".git/linked")));
        let state = git_state(&linked.0);
        let dirty = Arc::new(AtomicBool::new(false));
        let _watcher = watch_git_dir(&linked.0, dirty.clone()).unwrap();
        linked.git(&["commit", "--allow-empty", "-qm", "linked"]);
        for _ in 0..100 {
            if dirty.load(Ordering::Relaxed) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(dirty.load(Ordering::Relaxed));
        assert_ne!(git_state(&linked.0), state);
    }

    #[tokio::test]
    async fn busy_ignored_file_does_not_hide_an_edit() {
        let repo = TestRepo::new();
        repo.write(".gitignore", b"*.log\n");
        let mut watch = Watch::start(&repo).await;
        for i in 0..400 {
            repo.write("hot.log", format!("{i}").as_bytes());
        }
        watch.assert_quiet("ignored file").await;
        for i in 0..400 {
            repo.write("hot.log", format!("{i}").as_bytes());
        }
        repo.write("a.txt", b"edit\n");
        watch.assert_change("edit").await;
    }

    #[tokio::test]
    async fn ignore_rules_follow_the_gitignore_file() {
        let repo = TestRepo::new();
        repo.write(".gitignore", b"out/\n");
        repo.write("out/a.txt", b"one\n");
        let mut watch = Watch::start(&repo).await;
        repo.write("out/a.txt", b"two\n");
        watch.assert_quiet("ignored directory").await;
        repo.write(".gitignore", b"*.tmp\n");
        watch.assert_change("gitignore").await;
        repo.write("q.tmp", b"new\n");
        watch.assert_quiet("newly ignored file").await;
        repo.write("out/a.txt", b"three\n");
        watch
            .assert_change("directory that is no longer ignored")
            .await;
    }
}

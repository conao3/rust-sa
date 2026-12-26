//! Runs the `sa` binary against a private config directory.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("sa-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir.canonicalize().unwrap())
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn sa(home: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_sa"));
    command
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env_remove("PORT")
        .env_remove("PORTLESS_URL");
    command
}

fn start_server(home: &Path) -> (Server, u16) {
    let child = sa(home)
        .args(["--output", "text", "server", "start-server"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut server = Server(child);
    let mut line = String::new();
    BufReader::new(server.0.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    (server, port_of(line.split('\t').next().unwrap()))
}

fn port_of(url: &str) -> u16 {
    let authority = url.strip_prefix("http://127.0.0.1:").unwrap();
    authority.split('/').next().unwrap().trim().parse().unwrap()
}

fn request(port: u16, head: &str, body: &str) -> String {
    request_as(&format!("127.0.0.1:{port}"), port, head, body)
}

fn request_as(host: &str, port: u16, head: &str, body: &str) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    write!(
        stream,
        "{head}\r\nHost: {host}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    response
}

fn graphql(port: u16, headers: &str, query: &str) -> String {
    request(
        port,
        &format!("POST /api/graphql HTTP/1.1\r\nContent-Type: text/plain{headers}"),
        &serde_json::json!({ "query": query }).to_string(),
    )
}

fn git(repo: &Path, args: &[&str]) {
    let status = Command::new("git")
        .current_dir(repo)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "")
        .args(["-c", "user.name=Synthetic Author"])
        .args(["-c", "user.email=author@example.invalid"])
        .args(args)
        .status()
        .unwrap();
    assert!(status.success(), "{args:?}");
}

fn init_repo(home: &Path) -> PathBuf {
    let repo = home.join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "base"]);
    repo
}

#[test]
fn concurrent_comments_are_all_saved() {
    let home = TempDir::new("comments");
    let repo = init_repo(&home.0);
    let (_server, port) = start_server(&home.0);
    let repo = serde_json::to_string(repo.to_str().unwrap()).unwrap();
    std::thread::scope(|scope| {
        for i in 0..16 {
            let repo = &repo;
            scope.spawn(move || {
                let response = graphql(
                    port,
                    "",
                    &format!(
                        "mutation {{ addComment(repo: {repo}, rev: \"HEAD\", input: {{ path: \"a\", side: \"additions\", startLineNumber: 1, endLineNumber: 1, author: \"you\", body: \"{i}\" }}) {{ id }} }}"
                    ),
                );
                assert!(!response.contains("errors"), "{response}");
            });
        }
    });
    let response = graphql(
        port,
        "",
        &format!("{{ comments(repo: {repo}, rev: \"HEAD\") {{ id }} }}"),
    );
    let (_, body) = response.split_once("\r\n\r\n").unwrap();
    let body: serde_json::Value = serde_json::from_str(body).unwrap();
    let ids: std::collections::HashSet<_> = body["data"]["comments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|comment| comment["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids.len(), 16);
}

#[test]
fn cross_site_graphql_requests_are_rejected() {
    let home = TempDir::new("cross-site");
    let (_server, port) = start_server(&home.0);
    let foreign = "\r\nSec-Fetch-Site: cross-site\r\nOrigin: https://example.com";
    assert!(graphql(port, foreign, "{ health }").starts_with("HTTP/1.1 403"));
    let dev = "\r\nSec-Fetch-Site: cross-site\r\nOrigin: https://sa.localhost";
    assert!(graphql(port, dev, "{ health }").starts_with("HTTP/1.1 200"));
    assert!(graphql(port, "", "{ health }").starts_with("HTTP/1.1 200"));
}

#[test]
fn api_requests_for_a_foreign_host_are_rejected() {
    let home = TempDir::new("host");
    let (_server, port) = start_server(&home.0);
    for path in [
        "/api/graphql?query={health}",
        "/api/diff",
        "/api/blob",
        "/api/events",
    ] {
        let head = format!("GET {path} HTTP/1.1");
        let foreign = request_as(&format!("evil.example:{port}"), port, &head, "");
        assert!(foreign.starts_with("HTTP/1.1 403"), "{path}: {foreign}");
        for host in [format!("localhost:{port}"), "sa-api.localhost".into()] {
            let local = request_as(&host, port, &head, "");
            assert!(!local.starts_with("HTTP/1.1 403"), "{path}: {local}");
        }
    }
}

#[test]
fn closed_output_pipe_is_not_a_crash() {
    let home = TempDir::new("pipe");
    let mut child = sa(&home.0)
        .args(["schema", "get-graphql-schema"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
}

#[cfg(target_os = "linux")]
#[test]
fn server_responds_while_the_browser_opener_is_running() {
    use std::os::unix::fs::PermissionsExt;

    let home = TempDir::new("opener");
    let repo = init_repo(&home.0);
    let bin = home.0.join("bin");
    std::fs::create_dir(&bin).unwrap();
    let opener = bin.join("xdg-open");
    std::fs::write(
        &opener,
        "#!/bin/sh\nprintf '%s' \"$1\" >\"$HOME/url.tmp\"\nmv \"$HOME/url.tmp\" \"$HOME/url\"\nuntil [ -e \"$HOME/done\" ]; do sleep 0.05; done\n",
    )
    .unwrap();
    std::fs::set_permissions(&opener, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::env::join_paths(
        std::iter::once(bin).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let child = sa(&home.0)
        .current_dir(&repo)
        .env("PATH", path)
        .args(["diff", "open-review", "--spec", "HEAD"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut server = Server(child);
    let url = (0..200)
        .find_map(|_| {
            std::thread::sleep(Duration::from_millis(50));
            std::fs::read_to_string(home.0.join("url")).ok()
        })
        .expect("the opener receives the review URL");
    // Release the opener before asserting so that a failure leaves no process.
    let response = std::panic::catch_unwind(|| graphql(port_of(&url), "", "{ health }"));
    std::fs::write(home.0.join("done"), "").unwrap();
    assert!(response.unwrap().starts_with("HTTP/1.1 200"));
    let mut output = String::new();
    let mut stdout = BufReader::new(server.0.stdout.take().unwrap());
    while !output.ends_with("}\n") {
        assert_ne!(stdout.read_line(&mut output).unwrap(), 0);
    }
    assert!(output.contains("\"BrowserOpened\": true"), "{output}");
}

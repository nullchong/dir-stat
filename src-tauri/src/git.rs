//! Git 실행과 저장소 상태 판정. 거짓 초록이 가장 심각한 결함이므로, 실패는 항상 `failures`에 남긴다.

use std::ffi::OsString;
use std::io::{self, Read};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use serde::Serialize;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, TerminateJobObject,
};

const TIMEOUT: Duration = Duration::from_secs(30);
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 저장소의 대표 상태. 위젯 점과 상세 창 정렬에 쓴다.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Level {
    /// 미커밋 또는 미푸시
    Action,
    Failed,
    Pull,
    Clean,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", content = "message", rename_all = "camelCase")]
pub enum Failure {
    FolderMissing,
    NotRepository,
    GitMissing,
    Timeout,
    /// Git이 남긴 오류 메시지
    Git(String),
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BranchStatus {
    pub name: String,
    pub unpushed: u32,
    pub behind: u32,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoStatus {
    /// 현재 브랜치. detached HEAD이면 None
    pub head: Option<String>,
    pub uncommitted: u32,
    pub branches: Vec<BranchStatus>,
    /// 브랜치 전체의 미푸시 커밋 수. 여러 브랜치가 공유하는 커밋은 한 번만 센다.
    pub branches_unpushed: u32,
    /// detached HEAD에만 있는 커밋 수
    pub detached_unpushed: u32,
    pub no_remote: bool,
    /// 커밋이 하나도 없는 저장소
    pub empty: bool,
    pub failures: Vec<Failure>,
}

impl RepoStatus {
    pub fn unpushed(&self) -> u32 {
        self.detached_unpushed + self.branches_unpushed
    }

    pub fn behind(&self) -> u32 {
        self.branches.iter().map(|b| b.behind).sum()
    }

    /// 실패가 하나라도 있으면 Clean이 될 수 없다.
    pub fn level(&self) -> Level {
        if self.uncommitted > 0 || self.unpushed() > 0 {
            Level::Action
        } else if !self.failures.is_empty() {
            Level::Failed
        } else if self.behind() > 0 {
            Level::Pull
        } else {
            Level::Clean
        }
    }

    pub fn failed(message: &str) -> Self {
        RepoStatus { failures: vec![Failure::Git(message.into())], ..Default::default() }
    }
}

/// Git을 실행할 수 있는지 확인한다.
pub fn available() -> bool {
    let mut cmd = command(Path::new("."));
    cmd.arg("--version");
    !matches!(run(cmd, TIMEOUT), Err(Failure::GitMissing))
}

pub fn inspect(repo: &Path) -> RepoStatus {
    inspect_with(repo, TIMEOUT)
}

fn inspect_with(repo: &Path, timeout: Duration) -> RepoStatus {
    let mut status = RepoStatus::default();
    if !repo.is_dir() {
        status.failures.push(Failure::FolderMissing);
        return status;
    }
    if !repo.join(".git").exists() {
        status.failures.push(Failure::NotRepository);
        return status;
    }
    // 단계 하나가 실패해도 나머지 로컬 판정은 계속한다.
    for step in [fetch, read_worktree, read_branches] {
        if let Err(failure) = step(repo, timeout, &mut status) {
            if !status.failures.contains(&failure) {
                status.failures.push(failure);
            }
        }
    }
    status
}

fn fetch(repo: &Path, timeout: Duration, status: &mut RepoStatus) -> Result<(), Failure> {
    status.no_remote = git(repo, &["remote"], timeout)?.trim().is_empty();
    if !status.no_remote {
        let args = [
            "fetch",
            "--all",
            "--quiet",
            "--no-auto-maintenance",
            "--no-recurse-submodules",
            "--no-write-fetch-head",
        ];
        git(repo, &args, timeout)?;
    }
    Ok(())
}

fn read_worktree(repo: &Path, timeout: Duration, status: &mut RepoStatus) -> Result<(), Failure> {
    let args = [
        "status",
        "--porcelain=v2",
        "--branch",
        "--untracked-files=all",
        "--ignore-submodules=none",
        "-z",
    ];
    let out = git(repo, &args, timeout)?;
    let mut head = None;
    let mut entries = out.split('\0');
    while let Some(entry) = entries.next() {
        if let Some(name) = entry.strip_prefix("# branch.head ") {
            head = Some(name);
        } else if entry.starts_with(['1', '2', 'u', '?']) {
            status.uncommitted += 1;
            if entry.starts_with('2') {
                entries.next(); // 이름 변경은 원래 경로가 다음 항목으로 온다
            }
        }
    }
    match head {
        Some("(detached)") => {
            status.detached_unpushed =
                count(repo, &["HEAD", "--not", "--branches", "--remotes"], timeout)?;
        }
        Some(name) => status.head = Some(name.to_string()),
        None => return Err(Failure::Git("git status: branch.head missing".into())),
    }
    Ok(())
}

fn read_branches(repo: &Path, timeout: Duration, status: &mut RepoStatus) -> Result<(), Failure> {
    let format = "--format=%(refname)%09%(upstream)%09%(upstream:track,nobracket)";
    let out = git(repo, &["for-each-ref", format, "refs/heads"], timeout)?;
    // 대부분의 저장소는 미푸시가 없으므로, 한 번에 확인해 브랜치별 호출을 줄인다.
    if !out.is_empty() {
        status.branches_unpushed = count(repo, &["--branches", "--not", "--remotes"], timeout)?;
    }
    for line in out.lines() {
        let mut fields = line.split('\t');
        let (Some(refname), Some(upstream), Some(track)) =
            (fields.next(), fields.next(), fields.next())
        else {
            return Err(Failure::Git(format!("git for-each-ref: {line}")));
        };
        let unpushed = if status.branches_unpushed > 0 {
            count(repo, &[refname, "--not", "--remotes"], timeout)?
        } else {
            0
        };
        let behind = if upstream.starts_with("refs/remotes/") {
            parse_behind(track)?
        } else {
            0
        };
        status.branches.push(BranchStatus {
            name: refname.trim_start_matches("refs/heads/").to_string(),
            unpushed,
            behind,
        });
    }
    status.empty = status.branches.is_empty() && status.head.is_some();
    Ok(())
}

/// "ahead 1, behind 2" 형식에서 뒤처짐 개수를 읽는다.
fn parse_behind(track: &str) -> Result<u32, Failure> {
    match track.split(", ").find_map(|part| part.strip_prefix("behind ")) {
        Some(n) => n.parse().map_err(|_| Failure::Git(format!("upstream:track: {track}"))),
        None => Ok(0),
    }
}

fn count(repo: &Path, revs: &[&str], timeout: Duration) -> Result<u32, Failure> {
    let args = [&["rev-list", "--count"], revs].concat();
    let out = git(repo, &args, timeout)?;
    out.trim().parse().map_err(|_| Failure::Git(format!("git rev-list: {out}")))
}

/// 모든 Git 호출이 거치는 함수. 입력 창과 콘솔 창을 막고, 시간 초과 시 자식 프로세스까지 종료한다.
fn git(repo: &Path, args: &[&str], timeout: Duration) -> Result<String, Failure> {
    let mut cmd = command(repo);
    if args.first() == Some(&"fetch") {
        if let Some(ssh) = ssh_command(repo, timeout)? {
            cmd.env("GIT_SSH_COMMAND", ssh);
        }
    }
    cmd.args(args);
    let out = run(cmd, timeout)?;
    if out.code == Some(0) {
        Ok(out.stdout)
    } else {
        Err(Failure::Git(out.stderr.trim().to_string()))
    }
}

fn command(repo: &Path) -> Command {
    let mut cmd = Command::new("git");
    // fsmonitor는 저장소 설정으로 외부 명령이나 상주 프로세스를 띄우므로 끈다.
    cmd.args(["-c", "core.fsmonitor=false"])
        .current_dir(repo)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "never")
        .env("GIT_ASKPASS", "")
        .env("SSH_ASKPASS_REQUIRE", "never")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("LC_ALL", "C")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW);
    // .git이 손상됐을 때 상위 폴더의 다른 저장소를 대신 검사하지 않게 한다.
    if let Some(parent) = repo.parent() {
        cmd.env("GIT_CEILING_DIRECTORIES", parent);
    }
    cmd
}

/// 사용자의 SSH 설정을 유지한 채 입력 대기만 막는다. None이면 환경을 그대로 둔다.
fn ssh_command(repo: &Path, timeout: Duration) -> Result<Option<OsString>, Failure> {
    let mut ssh = std::env::var_os("GIT_SSH_COMMAND").unwrap_or_default();
    if ssh.is_empty() {
        let mut cmd = command(repo);
        cmd.args(["config", "--get", "core.sshCommand"]);
        ssh = run(cmd, timeout)?.stdout.trim().into(); // 미설정이면 빈 값
    }
    if ssh.is_empty() {
        if std::env::var_os("GIT_SSH").is_some() {
            return Ok(None);
        }
        ssh = "ssh".into();
    }
    // plink는 -o 옵션을 지원하지 않는다. 입력 대기는 timeout이 막는다.
    if !ssh.to_string_lossy().to_lowercase().contains("plink") {
        ssh.push(" -o BatchMode=yes");
    }
    Ok(Some(ssh))
}

struct Output {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

fn run(mut cmd: Command, timeout: Duration) -> Result<Output, Failure> {
    let deadline = Instant::now() + timeout;
    let mut child = cmd.spawn().map_err(|e| match e.kind() {
        io::ErrorKind::NotFound => Failure::GitMissing,
        _ => Failure::Git(e.to_string()),
    })?;
    let job = Job::new(&child);
    let stdout = read_all(child.stdout.take().expect("stdout is piped"));
    let stderr = read_all(child.stderr.take().expect("stderr is piped"));

    let left = || deadline.saturating_duration_since(Instant::now());
    let result = (|| {
        let stdout = stdout.recv_timeout(left()).ok()?;
        let stderr = stderr.recv_timeout(left()).ok()?;
        loop {
            match child.try_wait() {
                Ok(Some(exit)) => return Some((exit.code(), stdout, stderr)),
                Ok(None) if !left().is_zero() => thread::sleep(Duration::from_millis(5)),
                _ => return None,
            }
        }
    })();
    let Some((code, stdout, stderr)) = result else {
        job.terminate();
        let _ = child.kill();
        let _ = child.wait();
        return Err(Failure::Timeout);
    };
    match (stdout, stderr) {
        (Ok(stdout), Ok(stderr)) => Ok(Output {
            code,
            stdout: String::from_utf8_lossy(&stdout).into_owned(),
            stderr: String::from_utf8_lossy(&stderr).into_owned(),
        }),
        (Err(e), _) | (_, Err(e)) => Err(Failure::Git(e.to_string())),
    }
}

fn read_all(mut pipe: impl Read + Send + 'static) -> mpsc::Receiver<io::Result<Vec<u8>>> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = tx.send(pipe.read_to_end(&mut buf).map(|_| buf));
    });
    rx
}

/// git이 띄운 git-remote-https와 ssh까지 한 번에 종료하기 위한 Windows Job Object.
/// ssh는 중간 셸이 먼저 끝나 부모 관계가 끊길 수 있어 `taskkill /T`로는 부족하다.
struct Job(HANDLE);

impl Job {
    fn new(child: &Child) -> Self {
        // SAFETY: 이름과 보안 속성은 null이 허용되고, child 핸들은 호출 동안 유효하다.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            // 이미 끝난 프로세스면 실패하지만, 그때는 종료할 대상도 없다.
            if !job.is_null() {
                AssignProcessToJobObject(job, child.as_raw_handle());
            }
            Job(job)
        }
    }

    fn terminate(&self) {
        if !self.0.is_null() {
            // SAFETY: self.0은 drop 전까지 유효한 핸들이다.
            unsafe { TerminateJobObject(self.0, 1) };
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: 이 구조체만 핸들을 소유하고 한 번만 닫는다.
            unsafe { CloseHandle(self.0) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl RepoStatus {
        fn is_clean(&self) -> bool {
            self.level() == Level::Clean
        }
    }

    use std::fs;
    use std::io::Write;
    use std::net::{TcpListener, TcpStream};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// 원격(bare)과 작업 저장소 한 쌍. 모든 테스트가 한글과 공백이 있는 경로에서 돈다.
    struct Fixture {
        root: PathBuf,
        work: PathBuf,
    }

    impl Fixture {
        fn empty() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir()
                .join(format!("dir-stat 테스트 {}-{id}", std::process::id()));
            let work = root.join("작업 폴더");
            fs::create_dir_all(&work).unwrap();
            sh(&work, &["init", "-q", "-b", "main"]);
            Fixture { root, work }
        }

        /// 커밋 1개를 푸시한 상태
        fn pushed() -> Self {
            let f = Self::empty();
            sh(&f.root, &["init", "-q", "--bare", "-b", "main", "remote.git"]);
            f.commit("a.txt");
            f.git(&["remote", "add", "origin", "../remote.git"]);
            f.git(&["push", "-q", "-u", "origin", "main"]);
            f
        }

        fn git(&self, args: &[&str]) {
            sh(&self.work, args);
        }

        fn write(&self, name: &str, text: &str) {
            fs::write(self.work.join(name), text).unwrap();
        }

        fn commit(&self, name: &str) {
            self.write(name, name);
            self.git(&["add", "-A"]);
            self.git(&["commit", "-q", "-m", name]);
        }

        fn inspect(&self) -> RepoStatus {
            inspect(&self.work)
        }

        /// 판정 중 실패가 없어야 하는 경우
        fn ok(&self) -> RepoStatus {
            let s = self.inspect();
            assert_eq!(s.failures, [], "{s:?}");
            s
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn sh(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(["-c", "commit.gpgsign=false", "-c", "protocol.file.allow=always"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "git {args:?}: {err}");
    }

    fn unpushed(s: &RepoStatus, branch: &str) -> u32 {
        s.branches.iter().find(|b| b.name == branch).unwrap().unpushed
    }

    #[test]
    fn pushed_repo_is_clean() {
        let s = Fixture::pushed().ok();
        assert!(s.is_clean(), "{s:?}");
        assert_eq!(s.head.as_deref(), Some("main"));
    }

    #[test]
    fn untracked_file_is_uncommitted_but_ignored_is_not() {
        let f = Fixture::pushed();
        f.write(".gitignore", "*.log\n");
        f.git(&["add", "-A"]);
        f.git(&["commit", "-qm", "ignore"]);
        f.git(&["push", "-q"]);
        f.write("x.log", "");
        assert!(f.ok().is_clean());
        f.write("새 파일.txt", "");
        let s = f.ok();
        assert_eq!(s.uncommitted, 1);
        assert!(!s.is_clean());
    }

    #[test]
    fn hidden_untracked_setting_does_not_hide_files() {
        let f = Fixture::pushed();
        f.git(&["config", "status.showUntrackedFiles", "no"]);
        f.write("new.txt", "");
        assert_eq!(f.ok().uncommitted, 1);
    }

    #[test]
    fn modified_staged_and_renamed_are_counted_once_each() {
        let f = Fixture::pushed();
        f.commit("b.txt");
        f.git(&["mv", "a.txt", "1 renamed.txt"]);
        f.write("b.txt", "changed");
        f.write("c.txt", "staged");
        f.git(&["add", "c.txt"]);
        assert_eq!(f.ok().uncommitted, 3);
    }

    #[test]
    fn conflict_is_uncommitted() {
        let f = Fixture::pushed();
        f.git(&["switch", "-qc", "other"]);
        f.write("a.txt", "other");
        f.git(&["commit", "-qam", "other"]);
        f.git(&["switch", "-q", "main"]);
        f.write("a.txt", "main");
        f.git(&["commit", "-qam", "main"]);
        let merge = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com", "merge", "-q", "other"])
            .current_dir(&f.work)
            .output()
            .unwrap();
        assert!(!merge.status.success());
        assert_eq!(f.ok().uncommitted, 1);
    }

    #[test]
    fn unpushed_and_uncommitted_together() {
        let f = Fixture::pushed();
        f.commit("b.txt");
        f.commit("c.txt");
        f.write("d.txt", "");
        let s = f.ok();
        assert_eq!((s.unpushed(), s.uncommitted), (2, 1));
    }

    #[test]
    fn unpushed_on_other_branch_without_upstream() {
        let f = Fixture::pushed();
        f.git(&["switch", "-qc", "기능/hotfix"]);
        f.commit("b.txt");
        f.git(&["switch", "-q", "main"]);
        let s = f.ok();
        assert_eq!(s.head.as_deref(), Some("main"));
        assert_eq!((unpushed(&s, "main"), unpushed(&s, "기능/hotfix")), (0, 1));
    }

    #[test]
    fn upstream_that_is_a_local_branch_is_still_unpushed() {
        let f = Fixture::pushed();
        f.git(&["switch", "-qc", "base"]);
        f.commit("b.txt");
        f.git(&["branch", "-q", "--track", "child", "base"]);
        let s = f.ok();
        assert_eq!((unpushed(&s, "base"), unpushed(&s, "child")), (1, 1));
        assert_eq!(s.unpushed(), 1); // 같은 커밋은 한 번만 센다
    }

    #[test]
    fn gone_upstream_is_unpushed() {
        let f = Fixture::pushed();
        f.git(&["switch", "-qc", "topic"]);
        f.commit("b.txt");
        f.git(&["push", "-q", "-u", "origin", "topic"]);
        assert!(f.ok().is_clean());
        f.git(&["push", "-q", "origin", "--delete", "topic"]);
        assert_eq!(unpushed(&f.ok(), "topic"), 1);
    }

    #[test]
    fn behind_is_found_by_fetching() {
        let f = Fixture::pushed();
        sh(&f.root, &["clone", "-q", "remote.git", "other"]);
        let other = f.root.join("other");
        fs::write(other.join("b.txt"), "").unwrap();
        sh(&other, &["add", "-A"]);
        sh(&other, &["commit", "-qm", "b"]);
        sh(&other, &["push", "-q"]);
        let s = f.ok();
        assert_eq!((s.behind(), s.unpushed(), s.is_clean()), (1, 0, false));
        // 앞섬과 뒤처짐이 함께 있는 경우
        f.commit("c.txt");
        let s = f.ok();
        assert_eq!((s.behind(), s.unpushed()), (1, 1));
        // 검사가 사용자의 FETCH_HEAD를 만들거나 바꾸지 않는다
        assert!(!f.work.join(".git/FETCH_HEAD").exists());
    }

    #[test]
    fn repo_without_remote_is_unpushed() {
        let f = Fixture::empty();
        f.commit("a.txt");
        let s = f.ok();
        assert!(s.no_remote);
        assert_eq!(s.unpushed(), 1);
    }

    #[test]
    fn repo_without_commits() {
        let f = Fixture::empty();
        let s = f.ok();
        assert!(s.empty);
        assert_eq!((s.uncommitted, s.unpushed()), (0, 0));
        f.write("a.txt", "");
        assert_eq!(f.ok().uncommitted, 1);
    }

    #[test]
    fn detached_head_commit_is_unpushed() {
        let f = Fixture::pushed();
        f.git(&["switch", "-q", "--detach"]);
        assert!(f.ok().is_clean());
        f.commit("b.txt");
        let s = f.ok();
        assert_eq!(s.head, None);
        assert_eq!((s.detached_unpushed, s.unpushed()), (1, 1));
    }

    #[test]
    fn submodule_change_hidden_by_config_is_uncommitted() {
        let f = Fixture::pushed();
        f.git(&["submodule", "--quiet", "add", "../remote.git", "sub"]);
        f.git(&["commit", "-qm", "sub"]);
        f.git(&["push", "-q"]);
        f.git(&["config", "submodule.sub.ignore", "all"]);
        f.git(&["config", "diff.ignoreSubmodules", "all"]);
        assert!(f.ok().is_clean());
        f.write("sub/a.txt", "changed");
        assert_eq!(f.ok().uncommitted, 1);
    }

    #[test]
    fn worktree_is_inspected() {
        let f = Fixture::pushed();
        f.git(&["worktree", "add", "-q", "-b", "wt", "../wt"]);
        fs::write(f.root.join("wt/new.txt"), "").unwrap();
        let s = inspect(&f.root.join("wt"));
        assert_eq!((s.head.as_deref(), s.uncommitted), (Some("wt"), 1));
        assert_eq!(s.failures, []);
    }

    #[test]
    fn fetch_failure_keeps_local_result_and_is_never_clean() {
        let f = Fixture::pushed();
        fs::rename(f.root.join("remote.git"), f.root.join("moved.git")).unwrap();
        let s = f.inspect();
        assert!(matches!(s.failures[..], [Failure::Git(_)]), "{s:?}");
        assert_eq!(s.level(), Level::Failed);
        f.commit("b.txt");
        assert_eq!(f.inspect().unpushed(), 1);
    }

    #[test]
    fn broken_repo_does_not_fall_back_to_parent_repo() {
        let f = Fixture::pushed();
        let inner = f.work.join("inner");
        fs::create_dir_all(inner.join(".git")).unwrap();
        let s = inspect(&inner);
        assert!(!s.failures.is_empty() && !s.is_clean(), "{s:?}");
        assert_eq!(s.head, None);
    }

    #[test]
    fn missing_folder_and_non_repo() {
        let f = Fixture::empty();
        assert_eq!(inspect(&f.root.join("없음")).failures, [Failure::FolderMissing]);
        assert_eq!(inspect(&f.root).failures, [Failure::NotRepository]);
    }

    /// 응답하지 않는 서버에 연결한 자식 프로세스까지 종료되는지, 연결이 끊기는 것으로 확인한다.
    fn assert_timeout_kills_children(scheme: &str) {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let f = Fixture::pushed();
        let url = format!("{scheme}://127.0.0.1:{}/x.git", server.local_addr().unwrap().port());
        f.git(&["remote", "set-url", "origin", &url]);
        let accepted = thread::spawn(move || server.accept().unwrap().0);

        let start = Instant::now();
        let s = inspect_with(&f.work, Duration::from_secs(5));
        assert_eq!(s.failures, [Failure::Timeout]);
        assert!(!s.is_clean());
        assert!(start.elapsed() < Duration::from_secs(15), "{:?}", start.elapsed());

        assert!(accepted.is_finished(), "{scheme}: 자식 프로세스가 연결하지 않음");
        let mut conn: TcpStream = accepted.join().unwrap();
        conn.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut buf = [0; 1024];
        loop {
            match conn.read(&mut buf) {
                Ok(0) => break,
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::ConnectionReset => break,
                Err(e) => panic!("{scheme}: 자식 프로세스가 남아 있음: {e}"),
            }
        }
    }

    #[test]
    fn timeout_kills_http_children() {
        assert_timeout_kills_children("http");
    }

    #[test]
    fn timeout_kills_ssh_children() {
        assert_timeout_kills_children("ssh");
    }

    #[test]
    fn auth_request_fails_without_waiting_for_input() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let f = Fixture::pushed();
        let url = format!("http://127.0.0.1:{}/x.git", server.local_addr().unwrap().port());
        f.git(&["remote", "set-url", "origin", &url]);
        thread::spawn(move || {
            for conn in server.incoming() {
                let mut conn = conn.unwrap();
                let _ = conn.read(&mut [0; 4096]);
                let _ = conn.write_all(
                    b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"t\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
            }
        });
        let s = f.inspect();
        assert!(matches!(s.failures[..], [Failure::Git(_)]), "{s:?}");
    }

    #[test]
    fn user_ssh_command_is_kept() {
        let f = Fixture::empty();
        f.git(&["config", "core.sshCommand", "ssh -i my-key"]);
        let ssh = ssh_command(&f.work, TIMEOUT).unwrap().unwrap();
        assert_eq!(ssh, "ssh -i my-key -o BatchMode=yes");
        f.git(&["config", "core.sshCommand", "plink.exe"]);
        assert_eq!(ssh_command(&f.work, TIMEOUT).unwrap().unwrap(), "plink.exe");
    }
}

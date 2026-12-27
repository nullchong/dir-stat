#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod config;
mod git;

use std::panic::catch_unwind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tauri::{AppHandle, Emitter, LogicalSize, Manager};

const WORKERS: usize = 4;

/// 화면에 전달하는 전체 상태
#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct State {
    running: bool,
    /// 진행 중인 검사가 끝나면 한 번 더 검사한다.
    #[serde(skip)]
    again: bool,
    git_missing: bool,
    config_error: Option<String>,
    repos: Vec<Repo>,
}

#[derive(Serialize)]
struct Repo {
    path: String,
    /// 아직 검사하지 않았으면 None
    result: Option<Checked>,
}

#[derive(Serialize)]
struct Checked {
    /// Unix 시각 (ms)
    at: u64,
    level: git::Level,
    unpushed: u32,
    behind: u32,
    status: git::RepoStatus,
}

impl State {
    /// 새 검사를 시작해야 하면 true
    fn request(&mut self, force: bool) -> bool {
        if self.running {
            self.again |= force;
            return false;
        }
        self.running = true;
        true
    }

    /// 한 번 더 검사해야 하면 true
    fn finish(&mut self) -> bool {
        self.running = std::mem::take(&mut self.again);
        self.running
    }
}

type Shared = Mutex<State>;

#[tauri::command]
fn get_state(state: tauri::State<Shared>) -> serde_json::Value {
    serde_json::to_value(&*state.lock().unwrap()).expect("state is serializable")
}

#[tauri::command]
fn refresh(app: AppHandle) {
    request_scan(&app, true);
}

/// `force`는 사용자가 직접 요청한 검사. 진행 중이면 끝난 뒤 한 번 더 검사한다.
fn request_scan(app: &AppHandle, force: bool) {
    if !app.state::<Shared>().lock().unwrap().request(force) {
        return;
    }
    let app = app.clone();
    thread::spawn(move || loop {
        scan(&app);
        let again = app.state::<Shared>().lock().unwrap().finish();
        notify(&app);
        if !again {
            break;
        }
    });
}

fn scan(app: &AppHandle) {
    let shared = app.state::<Shared>();
    let loaded = config_file(app).and_then(|file| config::load(&file));
    let git_missing = !git::available();
    let paths: Vec<String> = {
        let mut state = shared.lock().unwrap();
        let (repositories, error) = match loaded {
            Ok(config) => (config.repositories, None),
            Err(e) => (Vec::new(), Some(e)),
        };
        state.config_error = error;
        state.git_missing = git_missing;
        // 새 결과가 나올 때까지 직전 결과를 유지한다.
        let mut old = std::mem::take(&mut state.repos);
        state.repos = repositories
            .into_iter()
            .map(|r| Repo {
                result: old.iter_mut().find(|o| o.path == r.path).and_then(|o| o.result.take()),
                path: r.path,
            })
            .collect();
        state.repos.iter().map(|r| r.path.clone()).collect()
    };
    notify(app);

    inspect_all(&paths, |index, status| {
        shared.lock().unwrap().repos[index].result = Some(Checked {
            at: SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64),
            level: status.level(),
            unpushed: status.unpushed(),
            behind: status.behind(),
            status,
        });
        notify(app);
    });
}

/// 최대 WORKERS개씩 검사하고, 끝나는 순서대로 `done`을 부른다.
fn inspect_all(paths: &[String], done: impl Fn(usize, git::RepoStatus) + Sync) {
    let next = AtomicUsize::new(0);
    thread::scope(|s| {
        for _ in 0..WORKERS.min(paths.len()) {
            s.spawn(|| {
                while let Some((index, path)) = {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    paths.get(index).map(|path| (index, path))
                } {
                    // 저장소 하나의 문제로 전체 검사가 멈추지 않게 한다.
                    let status = catch_unwind(|| git::inspect(Path::new(path)))
                        .unwrap_or_else(|_| git::RepoStatus::failed("internal error"));
                    done(index, status);
                }
            });
        }
    });
}

fn notify(app: &AppHandle) {
    let _ = app.emit("changed", ());
}

fn config_file(app: &AppHandle) -> Result<PathBuf, String> {
    app.path().app_data_dir().map(|dir| dir.join("config.json")).map_err(|e| e.to_string())
}

fn main() {
    tauri::Builder::default()
        .manage(Shared::default())
        .invoke_handler(tauri::generate_handler![get_state, refresh])
        .setup(|app| {
            // Windows widens small windows to its default minimum on creation, so set the size again.
            let widget = app.get_webview_window("widget").expect("widget window");
            widget.set_size(LogicalSize::new(56.0, 56.0))?;
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("failed to start app");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_request_during_scan_runs_exactly_once_more() {
        let mut state = State::default();
        assert!(state.request(false));
        assert!(!state.request(false)); // 주기 검사는 무시
        assert!(!state.finish());

        assert!(state.request(true));
        assert!(!state.request(true));
        assert!(!state.request(true));
        assert!(state.finish()); // 한 번 더
        assert!(!state.finish());
        assert!(state.request(false)); // 다시 시작 가능
    }

    #[test]
    fn every_repo_gets_a_result_even_if_some_fail() {
        let paths: Vec<String> = (0..10).map(|i| format!("C:\\없는 폴더\\{i}")).collect();
        let seen = Mutex::new(vec![0; paths.len()]);
        inspect_all(&paths, |index, status| {
            assert_eq!(status.level(), git::Level::Failed);
            seen.lock().unwrap()[index] += 1;
        });
        assert_eq!(*seen.lock().unwrap(), vec![1; paths.len()]);
    }
}

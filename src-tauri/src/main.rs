#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod config;
mod discover;
mod git;

use std::collections::{HashMap, HashSet};
use std::panic::catch_unwind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tauri::menu::{Menu, MenuItem};
use tauri::{AppHandle, Emitter, LogicalSize, Manager, PhysicalPosition, WebviewWindow, WindowEvent};

const WORKERS: usize = 4;
/// 위젯 창의 한 변 (논리 픽셀)
const WIDGET_SIZE: f64 = 56.0;

/// 화면에 전달하는 전체 상태
#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct State {
    running: bool,
    /// 진행 중인 검사가 끝나면 한 번 더 검사한다.
    #[serde(skip)]
    again: bool,
    /// 현재 전체 검사의 번호. 취소하면 바뀌어 이전 검사가 멈춘다.
    #[serde(skip)]
    scan_id: u64,
    /// 첫 검사가 끝났는지 여부
    #[serde(skip)]
    scanned: bool,
    git_missing: bool,
    config_error: Option<String>,
    repos: Vec<Repo>,
}

#[derive(Serialize)]
struct Repo {
    path: String,
    /// 이 저장소만 따로 새로고침하는 중
    checking: bool,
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
    /// 새 검사를 시작해야 하면 검사 번호
    fn request(&mut self, force: bool) -> Option<u64> {
        if self.running {
            self.again |= force;
            return None;
        }
        self.running = true;
        self.scan_id += 1;
        Some(self.scan_id)
    }

    /// 진행 중인 전체 검사가 있어 취소했으면 true
    fn cancel(&mut self) -> bool {
        if !self.running {
            return false;
        }
        self.running = false;
        self.again = false;
        self.scan_id += 1;
        true
    }

    /// 한 번 더 검사해야 하면 true
    fn finish(&mut self, id: u64) -> bool {
        if id != self.scan_id {
            return false; // 취소됐으므로 그 뒤에 시작한 검사의 상태를 건드리지 않는다
        }
        self.scanned = true;
        self.running = std::mem::take(&mut self.again);
        self.running
    }

    /// 위젯 점. 우선순위는 빨강, 회색, 파랑, 점 없음(Clean) 순서
    fn dot(&self) -> git::Level {
        let any = |level| {
            self.repos.iter().any(|r| r.result.as_ref().is_some_and(|c| c.level == level))
        };
        let unknown = !self.scanned
            || self.git_missing
            || self.config_error.is_some()
            || self.repos.iter().any(|r| r.result.is_none());
        if any(git::Level::Action) {
            git::Level::Action
        } else if unknown || any(git::Level::Failed) {
            git::Level::Failed
        } else if any(git::Level::Pull) {
            git::Level::Pull
        } else {
            git::Level::Clean
        }
    }

    /// 목록을 설정에 맞춘다. 새 결과가 나올 때까지 직전 결과를 유지한다.
    fn set_repos(&mut self, repositories: Vec<config::Repository>) {
        let mut old = std::mem::take(&mut self.repos);
        self.repos = repositories
            .into_iter()
            .map(|r| match old.iter().position(|o| o.path == r.path) {
                Some(index) => old.swap_remove(index),
                None => Repo { path: r.path, checking: false, result: None },
            })
            .collect();
    }
}

type Shared = Mutex<State>;

#[tauri::command]
fn get_state(state: tauri::State<Shared>) -> serde_json::Value {
    let state = state.lock().unwrap();
    let mut value = serde_json::to_value(&*state).expect("state is serializable");
    value["dot"] = serde_json::json!(state.dot());
    value
}

#[tauri::command]
fn refresh(app: AppHandle) {
    request_scan(&app, true);
}

/// 저장소 하나만 검사한다. 전체 검사와는 따로 진행된다.
#[tauri::command]
fn refresh_repo(app: AppHandle, path: String) {
    match app.state::<Shared>().lock().unwrap().repos.iter_mut().find(|r| r.path == path) {
        Some(repo) if !repo.checking => repo.checking = true,
        _ => return,
    }
    notify(&app);
    thread::spawn(move || {
        let status = inspect(&path);
        store(&app, &path, status, true);
    });
}

/// 전체 검사 중이면 취소하고, 아니면 상세 창을 연다.
#[tauri::command]
fn widget_click(app: AppHandle) {
    let cancelled = app.state::<Shared>().lock().unwrap().cancel();
    if cancelled {
        notify(&app);
    } else {
        show_detail(&app);
    }
}

/// async인 이유: 메뉴가 닫힐 때까지 기다리므로 WebView의 IPC 처리 안에서 열지 않는다.
#[tauri::command(async)]
fn widget_menu(app: AppHandle, window: WebviewWindow) -> Result<(), String> {
    let show = || -> tauri::Result<()> {
        let item = |id, text| MenuItem::with_id(&app, id, text, true, None::<&str>);
        let menu = Menu::with_items(
            &app,
            &[&item("refresh", "새로고침")?, &item("settings", "설정")?, &item("quit", "종료")?],
        )?;
        window.popup_menu(&menu)
    };
    show().map_err(|e| e.to_string())
}

#[tauri::command(async)]
fn save_position(app: AppHandle, window: WebviewWindow) -> Result<(), String> {
    let PhysicalPosition { x, y } = window.outer_position().map_err(|e| e.to_string())?;
    edit_config(&app, |config| config.widget_position = Some(config::Position { x, y }))
}

fn show_detail(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("detail") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
    request_scan(app, true);
}

/// 저장된 위치로 옮긴다. 저장된 위치가 없거나 설정을 읽을 수 없으면 Windows가 정한 위치를 쓴다.
fn restore_position(app: &AppHandle, widget: &WebviewWindow) -> tauri::Result<()> {
    let config = config_file(app).and_then(|file| config::load(&file)).unwrap_or_default();
    if let Some(saved) = config.widget_position {
        let screens: Vec<Screen> = widget
            .available_monitors()?
            .iter()
            .map(|m| Screen {
                x: m.position().x,
                y: m.position().y,
                width: m.size().width as i32,
                height: m.size().height as i32,
                widget: (WIDGET_SIZE * m.scale_factor()).ceil() as i32,
            })
            .collect();
        let config::Position { x, y } = fit(saved, &screens);
        widget.set_position(PhysicalPosition::new(x, y))?;
    }
    Ok(())
}

struct Screen {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    /// 이 모니터 배율에서의 위젯 한 변
    widget: i32,
}

/// 위젯 전체가 한 모니터 안에 들어오는 가장 가까운 위치
fn fit(saved: config::Position, screens: &[Screen]) -> config::Position {
    screens
        .iter()
        .map(|s| config::Position {
            x: saved.x.min(s.x + s.width - s.widget).max(s.x),
            y: saved.y.min(s.y + s.height - s.widget).max(s.y),
        })
        .min_by_key(|p| {
            let (dx, dy) = (p.x as i128 - saved.x as i128, p.y as i128 - saved.y as i128);
            dx * dx + dy * dy
        })
        .unwrap_or(saved)
}

#[derive(Serialize)]
struct Candidate {
    path: String,
    registered: bool,
}

/// 취소하면 None
#[tauri::command(async)]
fn pick_folder(window: tauri::WebviewWindow) -> Option<PathBuf> {
    rfd::FileDialog::new().set_parent(&window).pick_folder()
}

#[tauri::command(async)]
fn find_repos(app: AppHandle, folder: PathBuf) -> Result<Vec<Candidate>, String> {
    let known = known_keys(&app)?;
    let found = discover::find(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    Ok(found
        .into_iter()
        .map(|path| Candidate {
            registered: known.contains(&discover::key(&path)),
            path: path.to_string_lossy().into_owned(),
        })
        .collect())
}

#[tauri::command(async)]
fn add_repos(app: AppHandle, mut paths: Vec<String>) -> Result<(), String> {
    // 느린 드라이브에서 화면이 멈추지 않도록 경로 비교는 잠금 밖에서 한다.
    let mut known = known_keys(&app)?;
    paths.retain(|path| known.insert(discover::key(Path::new(path))));
    edit_config(&app, |config| {
        for path in paths {
            if !config.repositories.iter().any(|r| r.path == path) {
                config.repositories.push(config::Repository { path, rest: Default::default() });
            }
        }
    })?;
    request_scan(&app, true);
    Ok(())
}

/// 목록에서만 제거한다. 실제 폴더는 건드리지 않는다.
#[tauri::command(async)]
fn remove_repo(app: AppHandle, path: String) -> Result<(), String> {
    edit_config(&app, |config| config.repositories.retain(|r| r.path != path))
}

fn known_keys(app: &AppHandle) -> Result<HashSet<PathBuf>, String> {
    let config = config::load(&config_file(app)?)?;
    Ok(config.repositories.iter().map(|r| discover::key(Path::new(&r.path))).collect())
}

/// 상태 잠금을 잡은 채 읽고 저장하므로 동시 수정이나 검사 시작과 섞이지 않는다.
fn edit_config(app: &AppHandle, edit: impl FnOnce(&mut config::Config)) -> Result<(), String> {
    let file = config_file(app)?;
    {
        let shared = app.state::<Shared>();
        let mut state = shared.lock().unwrap();
        let mut config = config::load(&file)?;
        edit(&mut config);
        config::save(&file, &config)?;
        state.set_repos(config.repositories);
    }
    notify(app);
    Ok(())
}

/// `force`는 사용자가 직접 요청한 검사. 진행 중이면 끝난 뒤 한 번 더 검사한다.
fn request_scan(app: &AppHandle, force: bool) {
    let Some(id) = app.state::<Shared>().lock().unwrap().request(force) else { return };
    let app = app.clone();
    thread::spawn(move || loop {
        scan(&app, id);
        let again = app.state::<Shared>().lock().unwrap().finish(id);
        notify(&app);
        if !again {
            break;
        }
    });
}

fn scan(app: &AppHandle, id: u64) {
    let shared = app.state::<Shared>();
    let git_missing = !git::available();
    let paths: Vec<String> = {
        let mut state = shared.lock().unwrap();
        let loaded = config_file(app).and_then(|file| config::load(&file));
        let (repositories, error) = match loaded {
            Ok(config) => (config.repositories, None),
            Err(e) => (Vec::new(), Some(e)),
        };
        state.config_error = error;
        state.git_missing = git_missing;
        state.set_repos(repositories);
        state.repos.iter().map(|r| r.path.clone()).collect()
    };
    notify(app);

    // git fetch를 강제로 끊으면 잠금 파일이 남을 수 있다. 취소해도 시작한 저장소는 끝까지 검사하고
    // 그 결과를 반영하며, 남은 저장소만 건너뛴다.
    let cancelled = || shared.lock().unwrap().scan_id != id;
    inspect_all(&paths, cancelled, |index, status| store(app, &paths[index], status, false));
}

/// `single`은 refresh_repo의 결과인지 여부
fn store(app: &AppHandle, path: &str, status: git::RepoStatus, single: bool) {
    // 검사 중에 목록이 바뀔 수 있으므로 순번이 아니라 경로로 찾는다.
    if let Some(repo) =
        app.state::<Shared>().lock().unwrap().repos.iter_mut().find(|r| r.path == path)
    {
        if single {
            repo.checking = false;
        }
        repo.result = Some(Checked {
            at: SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64),
            level: status.level(),
            unpushed: status.unpushed(),
            behind: status.behind(),
            status,
        });
    }
    notify(app);
}

/// 같은 저장소를 동시에 검사하면 fetch끼리 잠금이 충돌하므로, 앞선 검사가 끝난 뒤 검사한다.
fn inspect(path: &str) -> git::RepoStatus {
    static LOCKS: Mutex<Option<HashMap<String, Arc<Mutex<()>>>>> = Mutex::new(None);
    let lock = LOCKS
        .lock()
        .unwrap()
        .get_or_insert_default()
        .entry(path.to_string())
        .or_default()
        .clone();
    let _guard = lock.lock().unwrap();
    // 저장소 하나의 문제로 전체 검사가 멈추지 않게 한다.
    catch_unwind(|| git::inspect(Path::new(path)))
        .unwrap_or_else(|_| git::RepoStatus::failed("internal error"))
}

/// 최대 WORKERS개씩 검사하고, 끝나는 순서대로 `done`을 부른다.
fn inspect_all(
    paths: &[String],
    cancelled: impl Fn() -> bool + Sync,
    done: impl Fn(usize, git::RepoStatus) + Sync,
) {
    let next = AtomicUsize::new(0);
    thread::scope(|s| {
        for _ in 0..WORKERS.min(paths.len()) {
            s.spawn(|| {
                while let Some((index, path)) = {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    paths.get(index).map(|path| (index, path))
                } {
                    if cancelled() {
                        break;
                    }
                    done(index, inspect(path));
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
        // 다른 플러그인보다 먼저 등록해야 두 번째 실행이 바로 끝난다.
        .plugin(tauri_plugin_single_instance::init(|app, _, _| show_detail(app)))
        .manage(Shared::default())
        .invoke_handler(tauri::generate_handler![
            get_state,
            refresh,
            refresh_repo,
            widget_click,
            widget_menu,
            save_position,
            pick_folder,
            find_repos,
            add_repos,
            remove_repo
        ])
        .on_menu_event(|app, event| match event.id().as_ref() {
            "refresh" => request_scan(app, true),
            // 설정 화면은 M5에서 추가한다. 그전까지는 저장소를 관리하는 상세 창을 연다.
            "settings" => show_detail(app),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                if window.label() == "detail" {
                    api.prevent_close();
                    let _ = window.hide();
                } else {
                    // 위젯이 없으면 앱을 끌 방법이 없으므로 함께 종료한다.
                    window.app_handle().exit(0);
                }
            }
        })
        .setup(|app| {
            // Windows widens small windows to its default minimum on creation, so set the size again.
            let widget = app.get_webview_window("widget").expect("widget window");
            restore_position(app.handle(), &widget)?;
            widget.set_size(LogicalSize::new(WIDGET_SIZE, WIDGET_SIZE))?;
            request_scan(app.handle(), true);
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
        let id = state.request(false).unwrap();
        assert!(state.request(false).is_none()); // 주기 검사는 무시
        assert!(!state.finish(id));

        let id = state.request(true).unwrap();
        assert!(state.request(true).is_none());
        assert!(state.request(true).is_none());
        assert!(state.finish(id)); // 한 번 더
        assert!(!state.finish(id));
        assert!(state.request(false).is_some()); // 다시 시작 가능
    }

    #[test]
    fn cancelled_scan_does_not_affect_next_one() {
        let mut state = State::default();
        assert!(!state.cancel()); // 검사 중이 아니면 취소할 것이 없다
        let old = state.request(true).unwrap();
        state.request(true); // 예약된 재검사도 함께 취소된다
        assert!(state.cancel());
        assert!(!state.running && !state.again);
        assert_eq!(state.dot(), git::Level::Failed); // 첫 검사가 취소되면 초록이 아니다

        let new = state.request(true).unwrap();
        assert!(!state.finish(old));
        assert!(state.running);
        assert!(!state.finish(new));
        assert!(!state.running);
    }

    #[test]
    fn cancel_skips_remaining_repos() {
        let paths: Vec<String> = (0..20).map(|i| format!("C:\\없는 폴더\\{i}")).collect();
        let count = AtomicUsize::new(0);
        inspect_all(&paths, || count.load(Ordering::SeqCst) > 0, |_, _| {
            count.fetch_add(1, Ordering::SeqCst);
        });
        let count = count.into_inner();
        assert!((1..=WORKERS).contains(&count), "{count}");
    }

    #[test]
    fn dot_follows_priority() {
        use git::{Level, Level::*};
        let state = |levels: &[Option<Level>]| State {
            scanned: true,
            repos: levels
                .iter()
                .map(|level| Repo {
                    path: String::new(),
                    checking: false,
                    result: level.map(|level| Checked {
                        at: 0,
                        level,
                        unpushed: 0,
                        behind: 0,
                        status: Default::default(),
                    }),
                })
                .collect(),
            ..Default::default()
        };
        assert_eq!(state(&[Some(Clean), Some(Pull), Some(Failed), Some(Action)]).dot(), Action);
        assert_eq!(state(&[None, Some(Action)]).dot(), Action);
        assert_eq!(state(&[Some(Clean), Some(Pull), Some(Failed)]).dot(), Failed);
        assert_eq!(state(&[Some(Pull), None]).dot(), Failed);
        assert_eq!(state(&[Some(Clean), Some(Pull)]).dot(), Pull);
        assert_eq!(state(&[Some(Clean)]).dot(), Clean);
        assert_eq!(state(&[]).dot(), Clean);
        assert_eq!(State::default().dot(), Failed); // 첫 검사 전
        assert_eq!(State { git_missing: true, ..state(&[]) }.dot(), Failed);
        assert_eq!(State { config_error: Some(String::new()), ..state(&[]) }.dot(), Failed);
    }

    #[test]
    fn position_is_moved_inside_nearest_screen() {
        let screens = [
            Screen { x: 0, y: 0, width: 1920, height: 1080, widget: 56 },
            Screen { x: -2560, y: 0, width: 2560, height: 1440, widget: 84 },
        ];
        let at = |x, y| {
            let p = fit(config::Position { x, y }, &screens);
            (p.x, p.y)
        };
        assert_eq!(at(1600, 80), (1600, 80));
        assert_eq!(at(-300, 1300), (-300, 1300)); // 왼쪽 모니터의 음수 좌표
        assert_eq!(at(1900, 1070), (1864, 1024)); // 일부만 밖
        assert_eq!(at(4000, 200), (1864, 200)); // 분리된 모니터
        assert_eq!(at(i32::MIN, i32::MAX), (-2560, 1356));
        assert_eq!(fit(config::Position { x: 5, y: 6 }, &[]), config::Position { x: 5, y: 6 });
    }

    #[test]
    fn every_repo_gets_a_result_even_if_some_fail() {
        let paths: Vec<String> = (0..10).map(|i| format!("C:\\없는 폴더\\{i}")).collect();
        let seen = Mutex::new(vec![0; paths.len()]);
        inspect_all(&paths, || false, |index, status| {
            assert_eq!(status.level(), git::Level::Failed);
            seen.lock().unwrap()[index] += 1;
        });
        assert_eq!(*seen.lock().unwrap(), vec![1; paths.len()]);
    }
}

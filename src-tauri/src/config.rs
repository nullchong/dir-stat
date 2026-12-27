//! 설정 JSON 읽기와 저장. 읽을 수 없는 파일을 빈 목록으로 간주하면 거짓 초록이 되므로 오류로 돌려준다.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Config {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub widget_position: Option<Position>,
    pub repositories: Vec<Repository>,
    /// 이 버전이 모르는 항목도 저장할 때 잃지 않는다.
    #[serde(flatten)]
    pub rest: Map<String, Value>,
}

/// 화면 전체 기준의 물리 픽셀 좌표
#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize)]
pub struct Position {
    pub x: i32,
    pub y: i32,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Repository {
    pub path: String,
    #[serde(flatten)]
    pub rest: Map<String, Value>,
}

pub fn load(file: &Path) -> Result<Config, String> {
    let text = match fs::read_to_string(file) {
        Ok(text) => text,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Config::default()),
        Err(e) => return Err(format!("{}: {e}", file.display())),
    };
    // 메모장 등으로 편집하면 BOM이 붙을 수 있다.
    let mut config: Config = serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("{}: {e}", file.display()))?;
    // 직접 편집해 생긴 중복은 하나만 남긴다.
    let mut seen = HashSet::new();
    config.repositories.retain(|r| seen.insert(r.path.clone()));
    Ok(config)
}

/// 도중에 중단돼도 원본이 남도록 임시 파일에 쓴 뒤 교체한다.
pub fn save(file: &Path, config: &Config) -> Result<(), String> {
    let temp = file.with_extension("json.tmp");
    let write = || -> io::Result<()> {
        if let Some(dir) = file.parent() {
            fs::create_dir_all(dir)?;
        }
        let mut out = File::create(&temp)?;
        out.write_all(&serde_json::to_vec_pretty(config)?)?;
        out.sync_all()?;
        drop(out);
        fs::rename(&temp, file)
    };
    write().map_err(|e| format!("{}: {e}", file.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_is_empty_but_broken_is_error() {
        let file = std::env::temp_dir().join(format!("dir-stat-config-{}.json", std::process::id()));
        assert!(load(&file).unwrap().repositories.is_empty());

        fs::write(&file, "\u{feff}{\"repositories\":[{\"path\":\"C:\\\\개발 폴더\\\\a\"}]}").unwrap();
        assert_eq!(load(&file).unwrap().repositories[0].path, "C:\\개발 폴더\\a");

        fs::write(&file, "{\"repositories\":[").unwrap();
        let result = load(&file);
        let kept = fs::read_to_string(&file).unwrap();
        fs::remove_file(&file).unwrap();
        assert!(result.is_err());
        assert_eq!(kept, "{\"repositories\":[");
    }

    #[test]
    fn save_replaces_file_and_keeps_unknown_fields() {
        let dir = std::env::temp_dir().join(format!("dir-stat 저장 {}", std::process::id()));
        let file = dir.join("config.json");
        save(&file, &Config::default()).unwrap(); // 폴더가 없어도 만든다
        fs::write(
            &file,
            r#"{"intervalMinutes":5,"repositories":[{"path":"C:\\가","x":1},{"path":"C:\\가"}]}"#,
        )
        .unwrap();

        let mut config = load(&file).unwrap();
        assert_eq!(config.repositories.len(), 1);
        config.repositories.push(Repository { path: "C:\\나".into(), rest: Map::new() });
        config.widget_position = Some(Position { x: -300, y: 80 });
        save(&file, &config).unwrap();

        let saved: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        let files = fs::read_dir(&dir).unwrap().count();
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(
            saved,
            serde_json::json!({
                "intervalMinutes": 5,
                "widgetPosition": { "x": -300, "y": 80 },
                "repositories": [{ "path": "C:\\가", "x": 1 }, { "path": "C:\\나" }]
            })
        );
        assert_eq!(files, 1); // 임시 파일이 남지 않는다
    }
}

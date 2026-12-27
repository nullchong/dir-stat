//! 설정 JSON 읽기. 읽을 수 없는 파일을 빈 목록으로 간주하면 거짓 초록이 되므로 오류로 돌려준다.

use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use serde::Deserialize;

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Config {
    pub repositories: Vec<Repository>,
}

#[derive(Debug, Deserialize)]
pub struct Repository {
    pub path: String,
}

pub fn load(file: &Path) -> Result<Config, String> {
    let text = match fs::read_to_string(file) {
        Ok(text) => text,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Config::default()),
        Err(e) => return Err(format!("{}: {e}", file.display())),
    };
    // 메모장 등으로 편집하면 BOM이 붙을 수 있다.
    serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("{}: {e}", file.display()))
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
}

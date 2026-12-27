//! 선택한 폴더 아래의 Git 저장소 찾기

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const MAX_DEPTH: usize = 4;
/// 용량이 크고 사용자가 작업하는 저장소가 없는 폴더
const SKIP: [&str; 8] = [
    ".git",
    "node_modules",
    "target",
    ".venv",
    "venv",
    "AppData",
    "$RECYCLE.BIN",
    "System Volume Information",
];

/// 선택한 폴더 자체도 포함한다. submodule을 찾기 위해 저장소 안쪽도 계속 탐색한다.
pub fn find(root: &Path) -> io::Result<Vec<PathBuf>> {
    fs::read_dir(root)?; // 선택한 폴더를 읽을 수 없으면 "저장소 없음"이 아니라 오류로 알린다
    let mut found = Vec::new();
    walk(root, 0, &mut found);
    found.sort();
    Ok(found)
}

fn walk(dir: &Path, depth: usize, found: &mut Vec<PathBuf>) {
    // worktree와 submodule은 .git이 파일이다.
    if dir.join(".git").exists() {
        found.push(dir.to_path_buf());
    }
    if depth == MAX_DEPTH {
        return;
    }
    // 권한이 없는 하위 폴더는 건너뛴다.
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        // 심볼릭 링크와 junction은 is_dir이 false이므로 순환하지 않는다.
        let is_dir = entry.file_type().is_ok_and(|t| t.is_dir());
        let name = entry.file_name();
        if is_dir && !SKIP.iter().any(|skip| name.eq_ignore_ascii_case(skip)) {
            walk(&entry.path(), depth + 1, found);
        }
    }
}

/// 같은 폴더인지 비교하기 위한 값. 대소문자, 끝의 구분자, 링크 차이를 없앤다.
pub fn key(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_folder_and_file_git_within_depth() {
        let root = std::env::temp_dir().join(format!("dir-stat 탐색 {}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for dir in [".git", "a b/.git", "1/2/3/4/.git", "1/2/3/4/5/.git", "node_modules/x/.git", "일반"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        fs::create_dir_all(root.join("a b/sub")).unwrap();
        fs::write(root.join("a b/sub/.git"), "gitdir: ../.git/modules/sub").unwrap();

        let found = find(&root);
        let same = key(&root.join("a b")) == key(&root.join("A B\\"));
        let missing = find(&root.join("없음"));
        fs::remove_dir_all(&root).unwrap();

        let mut expected =
            vec![root.clone(), root.join("1/2/3/4"), root.join("a b"), root.join("a b/sub")];
        expected.sort();
        assert_eq!(found.unwrap(), expected);
        assert!(same);
        assert!(missing.is_err());
    }
}

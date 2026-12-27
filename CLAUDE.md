# CLAUDE.md

## 커밋 요청 시 절차

1. `docs/PRD.md` 업데이트 (아래 범위 기준)
2. 아래 구조지도가 최신이 아니면 업데이트
3. 한글로 commit
4. 완료 응답: `PRD 업데이트 및 커밋 완료`
5. 오류 발생 시 해결 여부도 함께 보고

## PRD 업데이트 범위

- 이번 커밋으로 충족된 마일스톤 완료 기준 체크박스 → `[x]`
- 명세(요구사항) 변경 시 문서 버전 올리고 변경 이력에 한 줄 추가
- 해당 사항 없으면 PRD 수정하지 않음

## 커밋 메시지

- 형식: `gitmoji 한글 제목` (예: `💄 스타일 수정`, `✨ 새로운 기능`)
- Conventional Commits 타입 접두어(`feat:`, `style:` 등) 붙이지 말 것. `💄 style: 스타일 수정` ❌
- 변경 성격에 맞는 gitmoji 사용
- `Co-Authored-By:` 행과 `Claude-Session:` 행은 커밋 메시지에 포함하지 말 것
- PowerShell here-string(`@'...'@`) 사용 금지. 변수에 담아 사용:

```powershell
$msg = "✨ 제목`n`n- 항목1`n- 항목2"; git commit -m $msg
```

## 문장 작성

- 가운뎃점(`·`) 나열 금지. 와/과, 및, 또는 사용
- 예: `PRD·구조지도 업데이트` ❌ → `PRD와 구조지도 업데이트` ✅, `키·시크릿` ❌ → `키 또는 시크릿` ✅

## 금지 사항

- `git push` 금지
- 사용자의 명시적 지시 전 코드 작성 금지 (PRD 상태 참고)
- 비밀값 저장소 반입 금지: 서비스 계정 키, OAuth 시크릿, 웹훅 URL, 세션 키, Turnstile 시크릿, `.env`
- `.gitignore`를 가장 먼저 생성

## 구조지도

```
dir-stat/
├─ CLAUDE.md                  프로젝트 작업 규칙
├─ README.md                  앱 소개, 사용법, 실행 방법
├─ .gitignore                 빌드 결과물 제외
├─ docs/
│  └─ PRD.md                  제품 요구사항, 마일스톤, 변경 이력
├─ src-tauri/                 Tauri v2 앱 (Rust)
│  ├─ Cargo.toml, Cargo.lock  의존성 정의와 고정 버전
│  ├─ build.rs                Tauri 빌드 스크립트
│  ├─ tauri.conf.json         위젯 창과 상세 창, CSP, 설치 파일 설정
│  ├─ capabilities/           창별 권한 (widget.json, detail.json)
│  ├─ icons/icon.ico          앱 아이콘
│  └─ src/
│     ├─ main.rs              앱 진입점, 화면 명령, 동시 검사, 위젯 점과 메뉴 및 위치
│     ├─ git.rs               Git 실행, 저장소 상태 판정, 테스트
│     ├─ discover.rs          하위 저장소 탐색, 경로 비교
│     └─ config.rs            설정 JSON 읽기와 저장
└─ ui/
   ├─ widget.html, widget.js  위젯 화면, 클릭과 드래그 구분
   ├─ detail.html, detail.js  상세 창, 폴더 등록 화면
   └─ style.css               상세 창 스타일
```

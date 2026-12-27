const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const $ = (id) => document.getElementById(id);
const ORDER = ['action', 'failed', 'pending', 'pull', 'clean'];
const FAILURES = {
  folderMissing: '폴더 없음',
  notRepository: 'Git 저장소가 아님',
  gitMissing: 'Git 미설치',
  timeout: '시간 초과',
  git: 'Git 오류',
};

// 저장소 이름과 브랜치명은 신뢰할 수 없는 값이므로 항상 textContent로만 넣는다.
function el(tag, className, text) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

const time = (ms) => new Date(ms).toLocaleTimeString('ko-KR', { hour: '2-digit', minute: '2-digit', hour12: false });
const level = (repo) => repo.result?.level ?? 'pending';
const repoName = (path) => path.split(/[\\/]/).filter(Boolean).pop() ?? path;

function unpushedText({ unpushed, status }) {
  const names = status.branches.filter((b) => b.unpushed > 0).map((b) => b.name);
  if (status.detachedUnpushed > 0) names.push('detached HEAD');
  const onlyCurrent = names.length === 0 || (names.length === 1 && names[0] === (status.head ?? 'detached HEAD'));
  if (onlyCurrent) return `미푸시 ${unpushed}`;
  return `미푸시 ${unpushed}: ${names[0]}${names.length > 1 ? ` 외 ${names.length - 1}` : ''}`;
}

function badges(repo) {
  const r = repo.result;
  if (!r) return [el('span', 'badge', '확인 중')];
  const list = [];
  if (r.status.uncommitted > 0) list.push(el('span', 'badge action', `미커밋 ${r.status.uncommitted}`));
  if (r.unpushed > 0) list.push(el('span', 'badge action', unpushedText(r)));
  if (r.behind > 0) list.push(el('span', 'badge pull', `Pull 필요 ${r.behind}`));
  if (r.status.failures.length > 0) list.push(el('span', 'badge failed', '확인 실패'));
  if (r.level === 'clean') {
    list.push(r.status.empty ? el('span', 'badge', '빈 저장소') : el('span', 'badge clean', '모두 푸시됨'));
  }
  return list;
}

function more(repo) {
  const nodes = [el('p', '', repo.path)];
  const status = repo.result?.status;
  if (!status) return nodes;
  if (status.empty) nodes.push(el('p', '', '빈 저장소: 커밋 없음'));
  if (status.noRemote) nodes.push(el('p', '', '원격 없음'));
  if (status.detachedUnpushed > 0) nodes.push(el('p', '', `detached HEAD: 미푸시 ${status.detachedUnpushed}`));
  for (const b of status.branches) {
    const parts = [];
    if (b.unpushed > 0) parts.push(`미푸시 ${b.unpushed}`);
    if (b.behind > 0) parts.push(`Pull 필요 ${b.behind}`);
    if (parts.length > 0) nodes.push(el('p', '', `${b.name}: ${parts.join(', ')}`));
  }
  for (const f of status.failures) {
    nodes.push(el('p', '', `확인 실패: ${FAILURES[f.kind] ?? f.kind}`));
    if (f.message) nodes.push(el('pre', '', f.message));
  }
  return nodes;
}

// 다시 그려도 펼침 상태와 키보드 초점이 유지되도록 행을 재사용한다.
const rows = new Map();

function row(repo) {
  let node = rows.get(repo.path);
  if (!node) {
    node = el('details');
    node.append(el('summary'), el('div', 'more'));
    rows.set(repo.path, node);
  }
  const [summary, body] = node.children;
  const status = repo.result?.status;
  const box = el('span', 'badges');
  box.append(...badges(repo));
  summary.replaceChildren(
    el('span', `dot ${level(repo)}`),
    el('span', 'name', repoName(repo.path)),
    el('span', 'branch', status ? (status.head ?? (status.failures.length ? '' : 'detached HEAD')) : ''),
    box,
    el('span', 'time', repo.result ? time(repo.result.at) : ''),
  );
  body.replaceChildren(...more(repo));
  return node;
}

function render(state) {
  const repos = state.repos.toSorted((a, b) => ORDER.indexOf(level(a)) - ORDER.indexOf(level(b)));
  const count = (name) => repos.filter((r) => level(r) === name).length;

  const last = Math.max(0, ...repos.map((r) => r.result?.at ?? 0));
  $('checked').textContent = state.running ? '확인 중' : last ? `${time(last)} 확인` : '';

  const notice = state.gitMissing
    ? 'Git을 찾을 수 없음. Git for Windows 설치 후 앱을 다시 실행해야 함'
    : state.configError ? `설정 파일을 읽을 수 없음. ${state.configError}` : '';
  if ($('notice').textContent !== notice) $('notice').textContent = notice;
  $('notice').hidden = !notice;

  $('summary').hidden = repos.length === 0;
  $('summary').replaceChildren(
    el('li', '', `조치 필요 ${count('action')}`),
    el('li', '', `Pull 필요 ${count('pull')}`),
    el('li', '', `실패 ${count('failed')}`),
    el('li', '', `완료 ${count('clean')}`),
  );
  $('empty').hidden = state.running || repos.length > 0 || Boolean(notice);

  const nodes = repos.map(row);
  const current = [...$('repos').children];
  if (nodes.length !== current.length || nodes.some((n, i) => n !== current[i])) {
    const focused = document.activeElement;
    $('repos').replaceChildren(...nodes);
    if ($('repos').contains(focused)) focused.focus({ preventScroll: true });
  }
}

let latest = 0;
async function update() {
  const id = ++latest;
  const state = await invoke('get_state');
  if (id === latest) render(state);
}

$('refresh').addEventListener('click', () => invoke('refresh'));
listen('changed', update).then(() => invoke('refresh')).then(update);

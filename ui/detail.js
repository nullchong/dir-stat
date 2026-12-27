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

function badges(repo, running) {
  const r = repo.result;
  if (!r) return [el('span', 'badge', running || repo.checking ? '확인 중' : '확인 안 됨')];
  const list = [];
  if (r.status.uncommitted > 0) list.push(el('span', 'badge action', `미커밋 ${r.status.uncommitted}`));
  if (r.unpushed > 0) list.push(el('span', 'badge action', unpushedText(r)));
  if (r.behind > 0) list.push(el('span', 'badge pull', `Pull 필요 ${r.behind}`));
  if (r.status.failures.length > 0) list.push(el('span', 'badge failed', '확인 실패'));
  if (r.level === 'clean' && r.status.empty) list.push(el('span', 'badge', '빈 저장소'));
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

function row(repo, running) {
  let node = rows.get(repo.path);
  if (!node) {
    node = el('details');
    const remove = el('button', 'remove', '등록 해제');
    remove.type = 'button';
    remove.title = '목록에서만 제거하며 실제 폴더는 그대로 둠';
    remove.addEventListener('click', () => attempt(async () => {
      await invoke('remove_repo', { path: repo.path });
      rows.delete(repo.path);
    }));
    const check = el('button', 'check');
    check.type = 'button';
    check.append($('refresh').querySelector('svg').cloneNode(true));
    check.addEventListener('click', (e) => {
      e.preventDefault(); // 행이 펼쳐지거나 접히지 않게 한다
      invoke('refresh_repo', { path: repo.path });
    });
    const head = el('summary');
    head.append(el('span', 'info'), check);
    node.append(head, el('div', 'more'), remove);
    rows.set(repo.path, node);
  }
  const [summary, body] = node.children;
  const [info, check] = summary.children;
  // disabled로 바꾸면 키보드 초점을 잃으므로 표시만 바꾼다. 중복 요청은 Rust에서 무시한다.
  check.title = repo.checking ? '확인 중' : '새로고침';
  check.setAttribute('aria-label', `${repoName(repo.path)} ${check.title}`);
  check.setAttribute('aria-disabled', repo.checking);
  const status = repo.result?.status;
  const box = el('span', 'badges');
  box.append(...badges(repo, running));
  const dot = el('span', `dot ${level(repo)}`);
  // 이상 없는 행은 배지가 없으므로 점에 설명을 붙인다.
  if (level(repo) === 'clean' && !status.empty) {
    dot.title = '모두 푸시됨';
    dot.setAttribute('role', 'img');
    dot.setAttribute('aria-label', dot.title);
  }
  info.replaceChildren(
    dot,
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

  // 일부만 새로고침했을 때 전체가 방금 확인된 것처럼 보이지 않도록 가장 오래된 시각을 쓴다.
  const checked = repos.filter((r) => r.result).map((r) => r.result.at);
  $('checked').textContent = state.running ? '확인 중' : checked.length ? `${time(Math.min(...checked))} 확인` : '';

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

  const nodes = repos.map((repo) => row(repo, state.running));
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

async function attempt(action) {
  $('error').hidden = true;
  try {
    await action();
  } catch (e) {
    $('error').textContent = `처리하지 못함. ${e}`;
    $('error').hidden = false;
  }
}

const checkedPaths = () => [...$('candidates').querySelectorAll('input:checked:enabled')].map((i) => i.value);
const syncConfirm = () => { $('confirm').disabled = checkedPaths().length === 0; };

function openPicker(folder, candidates) {
  $('picker-folder').textContent = candidates.length ? folder : `${folder}: 저장소를 찾지 못함`;
  $('candidates').replaceChildren(...candidates.map(({ path, registered }) => {
    const label = el('label');
    const input = el('input');
    input.type = 'checkbox';
    input.value = path;
    input.checked = input.disabled = registered;
    const name = path === folder ? repoName(path) : path.slice(folder.length).replace(/^[\\/]+/, '');
    label.append(input, el('span', '', registered ? `${name} (등록됨)` : name));
    return label;
  }));
  syncConfirm();
  $('picker').returnValue = ''; // Esc로 닫으면 이전 값이 남는다
  $('picker').showModal();
}

$('add').addEventListener('click', () => attempt(async () => {
  $('add').disabled = true;
  try {
    const folder = await invoke('pick_folder');
    if (!folder) return;
    $('add').textContent = '저장소 찾는 중';
    openPicker(folder, await invoke('find_repos', { folder }));
  } finally {
    $('add').textContent = '+ 폴더 추가';
    $('add').disabled = false;
  }
}));
$('candidates').addEventListener('change', syncConfirm);
$('picker').addEventListener('close', () => {
  if ($('picker').returnValue === 'add') attempt(() => invoke('add_repos', { paths: checkedPaths() }));
});
$('refresh').addEventListener('click', () => invoke('refresh'));
listen('changed', update).then(update);

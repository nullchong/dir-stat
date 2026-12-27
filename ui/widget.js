const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const { getCurrentWindow } = window.__TAURI__.window;

const DRAG_DISTANCE = 4;
const LABELS = {
  action: '미커밋 또는 미푸시 있음',
  failed: '확인 실패 또는 확인 전',
  pull: 'Pull 필요',
  clean: '조치할 작업 없음',
};
const widget = document.getElementById('widget');
const appWindow = getCurrentWindow();

let latest = 0;
async function update() {
  const id = ++latest;
  const { dot, running } = await invoke('get_state');
  if (id !== latest) return;
  widget.className = `${dot}${running ? ' running' : ''}`;
  widget.title = LABELS[dot] + (running ? ' (확인 중, 누르면 취소)' : '');
  widget.setAttribute('aria-label', `Git 작업 상태: ${widget.title}`);
}

// 조금이라도 끌면 창 이동, 아니면 클릭으로 본다.
let start = null;
let dragged = false;
widget.addEventListener('pointerdown', (e) => {
  dragged = false;
  start = e.button === 0 ? { x: e.screenX, y: e.screenY } : null;
});
widget.addEventListener('pointermove', (e) => {
  if (!start || !(e.buttons & 1)) return;
  if (Math.hypot(e.screenX - start.x, e.screenY - start.y) < DRAG_DISTANCE) return;
  start = null;
  dragged = true;
  appWindow.startDragging();
});
widget.addEventListener('click', (e) => {
  if (dragged && e.detail > 0) return; // detail이 0이면 키보드 입력
  if (e.detail > 1) return; // 더블클릭이 방금 시작한 검사를 취소하지 않게 한다
  invoke('widget_click');
});
document.addEventListener('contextmenu', (e) => {
  e.preventDefault();
  invoke('widget_menu');
});

// 이동 중에는 이벤트가 계속 오므로 멈춘 뒤 한 번만 저장한다.
let timer;
appWindow.onMoved(() => {
  if (!dragged) return;
  clearTimeout(timer);
  timer = setTimeout(() => invoke('save_position').catch(console.error), 300);
});

listen('changed', update).then(update);

const windows = document.getElementById('windows');
const status = document.getElementById('status');
let timer, busy = false, refreshAgain = false, lastSnapshot;
async function command(command) {
  try { await waycore.command(command); status.textContent = ''; schedule(); }
  catch (error) { status.textContent = error.message; }
}
function schedule() { clearTimeout(timer); timer = setTimeout(refresh, 40); }
async function refresh() {
  if (busy) { refreshAgain = true; return; }
  busy = true;
  try {
    const items = await waycore.query('windows');
    const snapshot = JSON.stringify(items);
    if (snapshot !== lastSnapshot) {
      lastSnapshot = snapshot;
      windows.replaceChildren(...items.map(item => {
        const task = document.createElement('div');
        task.className = `task${item.focused ? ' active' : ''}`;
        const focus = document.createElement('button');
        focus.className = 'focus';
        focus.textContent = item.title || item.app_id || 'Untitled window';
        focus.title = `${item.app_id}\nClick to focus · Right-click to maximize or restore`;
        focus.onclick = () => command({focus: item.id});
        focus.oncontextmenu = event => { event.preventDefault(); command({set_state: [item.id, 'toggle_maximize']}); };
        const close = document.createElement('button');
        close.className = 'close'; close.textContent = '×';
        close.setAttribute('aria-label', `Close ${item.title || item.app_id}`);
        close.onclick = () => command({close: item.id});
        task.append(focus, close);
        return task;
      }));
    }
    status.textContent = '';
  } catch (error) { status.textContent = error.message; }
  finally { busy = false; if (refreshAgain) { refreshAgain = false; schedule(); } }
}
document.getElementById('terminal').onclick = () => command('spawn_terminal');
waycore.onEvent(schedule);
waycore.onConnection(({connected, error}) => { if (connected) schedule(); else status.textContent = error; });
// Reconcile state without a corresponding event yet (maximize/minimize).
setInterval(schedule, 1000);
function clock() { document.getElementById('clock').textContent = new Date().toLocaleTimeString([], {hour: '2-digit', minute: '2-digit'}); }
setInterval(clock, 1000); clock(); refresh();

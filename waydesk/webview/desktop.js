const status = document.getElementById('status');
async function connect() {
  try { status.textContent = `Waycore ${await waycore.query('version')} · Webview shell`; }
  catch (error) { status.textContent = error.message; }
}
document.getElementById('terminal').onclick = async () => {
  try { await waycore.command('spawn_terminal'); }
  catch (error) { status.textContent = error.message; }
};
waycore.onConnection(({connected, error}) => { if (connected) connect(); else status.textContent = error; });
connect();

(() => {
  if (window.top !== window) return;
  const pending = new Map();
  const events = new Set();
  const connections = new Set();
  const session = `${Date.now()}:${Math.random()}`;
  let sequence = 0;
  const notify = (listeners, value) => {
    for (const listener of listeners) {
      try { listener(value); } catch (error) { console.error(error); }
    }
  };
  Object.defineProperty(window, '__waycoreReceive', {value(message) {
    if (message.kind === 'reply') {
      const entry = pending.get(message.id);
      if (!entry) return;
      pending.delete(message.id);
      clearTimeout(entry.timer);
      if (message.error) entry.reject(new Error(message.error));
      else entry.resolve(message.reply);
    } else if (message.kind === 'event') notify(events, message.event);
    else if (message.kind === 'connection') notify(connections, message);
  }});
  function request(request) {
    return new Promise((resolve, reject) => {
      if (pending.size >= 64) { reject(new Error('Too many pending Waycore requests')); return; }
      const id = `${session}:${++sequence}`;
      const timer = setTimeout(() => {
        pending.delete(id);
        reject(new Error('Waycore request timed out'));
      }, 5000);
      pending.set(id, {resolve, reject, timer});
      try { window.ipc.postMessage(JSON.stringify({id, request})); }
      catch (error) { clearTimeout(timer); pending.delete(id); reject(error); }
    });
  }
  Object.defineProperty(window, 'waycore', {value: Object.freeze({
    query: async name => (await request({query: name}))[name],
    command: command => request({command}),
    onEvent(callback) { events.add(callback); return () => events.delete(callback); },
    onConnection(callback) { connections.add(callback); return () => connections.delete(callback); }
  })});
})();

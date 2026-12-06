// Run with: node --test crates/waycore-webview/tests/bridge.cjs
const {test} = require('node:test');
const assert = require('node:assert/strict');
const vm = require('node:vm');
const fs = require('node:fs');
const path = require('node:path');
function frontend() {
  const sent = [];
  const window = {ipc: {postMessage: body => sent.push(JSON.parse(body))}};
  window.top = window;
  vm.runInNewContext(fs.readFileSync(path.join(__dirname, '../src/bridge.js'), 'utf8'), {
    window, setTimeout, clearTimeout, console
  });
  return {window, api: window.waycore, sent};
}
test('query and command replies go to their original callers, in either order', async () => {
  const {window, api, sent} = frontend();
  const windows = api.query('windows');
  const focus = api.command({focus: 42});
  assert.equal(sent[0].request.query, 'windows');
  assert.equal(sent[1].request.command.focus, 42);
  window.__waycoreReceive({kind: 'reply', id: sent[1].id, reply: 'ok'});
  assert.equal(await focus, 'ok');
  window.__waycoreReceive({kind: 'reply', id: sent[0].id, reply: {windows: [{id: 42}]}});
  assert.equal((await windows)[0].id, 42);
});
test('native failures reject promises and events can be unsubscribed', async () => {
  const {window, api, sent} = frontend();
  const query = api.query('version');
  const rejected = assert.rejects(query, /disconnected/);
  window.__waycoreReceive({kind: 'reply', id: sent[0].id, error: 'disconnected'});
  await rejected;
  const events = [];
  const unsubscribe = api.onEvent(event => events.push(event));
  window.__waycoreReceive({kind: 'event', event: {type: 'window_closed', id: 42}});
  unsubscribe();
  window.__waycoreReceive({kind: 'event', event: {type: 'window_closed', id: 43}});
  assert.equal(events.length, 1);
  assert.equal(events[0].id, 42);
});

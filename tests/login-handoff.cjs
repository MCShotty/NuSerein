// Offline VM test only. Node is never a messaging runtime dependency.
const assert = require('node:assert/strict');
const vm = require('node:vm');
const fs = require('node:fs');
const source = fs.readFileSync('crates/platform/src/login-handoff.js', 'utf8').replace('__SEREIN_LOGIN_CAPABILITY__', 'SYNTHETIC_CAPABILITY:');
function setup(origin = 'https://discord.com') {
  const messages = [];
  let now = 0;
  let fetchCalls = 0;
  class XHR { open() {} setRequestHeader() {} }
  const context = { location: {origin, href: origin + '/login'}, XMLHttpRequest: XHR, Headers, Request, URL, Date: { now: () => now }, WeakMap };
  context.window = context; context.top = context;
  context.ipc = {postMessage: value => messages.push(value)};
  context.fetch = () => { fetchCalls += 1; return Promise.resolve(); };
  vm.runInNewContext(source, context);
  return {context, messages, expire: () => now = 600001, fetchCalls: () => fetchCalls};
}
{
  const {context, messages} = setup();
  const xhr = new context.XMLHttpRequest();
  xhr.open('GET', 'https://evil.test/api/v10/users/@me');
  xhr.setRequestHeader('Authorization', 'SYNTHETIC_OTHER_ORIGIN');
  assert.equal(messages.length, 0);
  xhr.open('GET', '/api/v10/users/@me');
  for (const invalid of ['x'.repeat(2049), 'short', 'Bearer SYNTHETIC_TOKEN', '\u00e9'.repeat(20), 'SYNTHETIC\x01CONTROL']) {
    xhr.setRequestHeader('Authorization', invalid);
  }
  assert.equal(messages.length, 0);
  xhr.setRequestHeader('Authorization', 'SYNTHETIC_SESSION_MARKER');
  xhr.setRequestHeader('Authorization', 'SYNTHETIC_SESSION_MARKER');
  assert.deepEqual(messages, ['SYNTHETIC_CAPABILITY:SYNTHETIC_SESSION_MARKER']);
  // Distinct non-session header followed by a later valid session token can redeliver within the cap.
  xhr.setRequestHeader('Authorization', 'SYNTHETIC_UPDATED_MARKER');
  assert.deepEqual(messages, [
    'SYNTHETIC_CAPABILITY:SYNTHETIC_SESSION_MARKER',
    'SYNTHETIC_CAPABILITY:SYNTHETIC_UPDATED_MARKER',
  ]);
  for (let i = 0; i < 16; i += 1) {
    xhr.setRequestHeader('Authorization', `SYNTHETIC_BOUNDED_${String(i).padStart(4, '0')}`);
  }
  assert.equal(messages.length, 8);
}
{
  const {context, messages, fetchCalls} = setup();
  context.fetch('https://discord.com/api/v10/users/@me', {headers:{authorization:'SYNTHETIC_FETCH_MARKER'}});
  assert.deepEqual(messages, ['SYNTHETIC_CAPABILITY:SYNTHETIC_FETCH_MARKER']);
  const request = new Request('https://discord.com/api/v10/users/@me', {
    headers: { authorization: 'SYNTHETIC_REQUEST_MARKER' },
  });
  context.fetch(request);
  assert.deepEqual(messages, [
    'SYNTHETIC_CAPABILITY:SYNTHETIC_FETCH_MARKER',
    'SYNTHETIC_CAPABILITY:SYNTHETIC_REQUEST_MARKER',
  ]);
  // Malformed Headers input or missing/throwing IPC must never break Discord's fetch call.
  const before = fetchCalls();
  context.fetch('https://discord.com/api/v10/users/@me', { headers: [['Bad Header\nName', 'value']] });
  assert.equal(fetchCalls(), before + 1);
  context.ipc = undefined;
  context.fetch('https://discord.com/api/v10/users/@me', { headers: { authorization: 'SYNTHETIC_NO_IPC_MARKER' } });
  assert.equal(fetchCalls(), before + 2);
}
{
  const {context, messages, expire} = setup();
  expire();
  context.fetch('https://discord.com/api/v10/users/@me', {headers:{authorization:'SYNTHETIC_EXPIRED_MARKER'}});
  assert.equal(messages.length, 0);
}
{
  const {context, messages} = setup('https://evil.test');
  context.fetch('https://discord.com/api/v10/users/@me', {headers:{authorization:'SYNTHETIC_FETCH_MARKER'}});
  assert.equal(messages.length, 0);
}
console.log('Authentication handoff: origin, ASCII/byte cap, bounded redelivery, Request/error safety and fetch/XHR checks passed (synthetic only).');


// WebKit6 does not identify the sender frame in its script-message callback.
// Its bridge sends only a boolean; native code queries the bounded main-frame slot.
const linuxCapability = 'a'.repeat(64) + ':';
const linuxBridge = fs.readFileSync('crates/platform/src/login-linux-bridge.js', 'utf8')
  .replace('__SEREIN_LOGIN_CAPABILITY__', linuxCapability);
const linuxHandoff = fs.readFileSync('crates/platform/src/login-handoff.js', 'utf8')
  .replace('__SEREIN_LOGIN_CAPABILITY__', linuxCapability);
function linuxSetup({ origin = 'https://discord.com', frame = false } = {}) {
  const messages = [];
  let now = 0;
  class XHR { open() {} setRequestHeader() {} }
  const context = {
    location: { origin, href: origin + '/login' }, XMLHttpRequest: XHR,
    Headers, Request, URL, WeakMap, Date: { now: () => now },
    webkit: { messageHandlers: { sereinLogin: { postMessage: value => messages.push(value) } } },
    fetch: () => Promise.resolve(),
  };
  context.window = context; context.top = frame ? {} : context;
  vm.createContext(context);
  vm.runInContext(linuxBridge, context);
  vm.runInContext(linuxHandoff, context);
  return { context, messages, expire: () => now = 600001,
    take: () => context['__serein_login_take_' + linuxCapability.slice(0, -1)]() };
}
{
  const { context, messages, take } = linuxSetup();
  for (const value of [null, true, {}, 'wrong:' + 'x'.repeat(16), linuxCapability + 'x'.repeat(2049),
      linuxCapability + 'short', linuxCapability + ' '.repeat(16), linuxCapability + '\u00e9'.repeat(16)]) {
    context.ipc.postMessage(value);
  }
  assert.equal(messages.length, 0);
  assert.equal(take(), null);
  const ipc = context.ipc;
  vm.runInContext('window.ipc = {}; window.ipc.postMessage = () => {}', context);
  assert.equal(context.ipc, ipc);
  assert.equal(Object.getOwnPropertyDescriptor(context, 'ipc').configurable, false);
  assert.equal(Object.getOwnPropertyDescriptor(context, '__serein_login_take_' + linuxCapability.slice(0, -1)).writable, false);
  // Non-ASCII and control-character headers via XHR must be rejected before touching the Linux bridge latch.
  const xhr = new context.XMLHttpRequest();
  xhr.open('GET', '/api/v10/users/@me');
  xhr.setRequestHeader('Authorization', '\u00e9'.repeat(20));
  xhr.setRequestHeader('Authorization', 'SYNTHETIC\x07CONTROL');
  assert.equal(messages.length, 0);
  assert.equal(take(), null);
  context.fetch('/api/v10/users/@me', { headers: { authorization: 'SYNTHETIC_LINUX_SESSION' } });
  assert.deepEqual(messages, [true]);
  assert.equal(take(), linuxCapability + 'SYNTHETIC_LINUX_SESSION');
  assert.equal(take(), null);
  context.ipc.postMessage(linuxCapability + 'SYNTHETIC_DUPLICATE_SESSION');
  assert.deepEqual(messages, [true]);
}
for (const options of [{origin: 'https://evil.test'}, {frame: true}]) {
  const { context, messages } = linuxSetup(options);
  assert.equal(context.ipc, undefined);
  assert.equal(messages.length, 0);
}
{
  const { context, messages, expire, take } = linuxSetup();
  context.ipc.postMessage(linuxCapability + 'SYNTHETIC_EXPIRED_SESSION');
  expire();
  assert.equal(take(), null);
  assert.deepEqual(messages, [true]);
}
{
  const { context, messages, take } = linuxSetup();
  context.ipc.postMessage(linuxCapability + 'SYNTHETIC_NAVIGATED_SESSION');
  context.location.origin = 'https://evil.test';
  assert.equal(take(), null);
  context.location.origin = 'https://discord.com';
  assert.equal(take(), null);
  assert.deepEqual(messages, [true]);
}
console.log('Linux bridge: main-frame origin, ASCII byte cap, protected one-shot slot, expiry and token-free wake checks passed (synthetic only).');

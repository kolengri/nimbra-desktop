import test from 'node:test';
import assert from 'node:assert/strict';
import { installProviderReturn } from './provider-return.js';

test('device return survives reopening and only finishes the originating profile grant', async () => {
  const values = new Map(), calls = [], completed = [];
  let user = 'first';
  let callback;
  let attempt = 'a'.repeat(43);
  const client = {
    auth: { getSession: async () => ({ data: { session: { user: { id: user } } } }) },
    functions: { invoke: async (service, { body }) => {
      calls.push({ service, body });
      if (body.action === 'oauth.begin') return { data: { url: 'https://accounts.google.com/example?state=' + attempt } };
      return { data: { mailbox: { email: 'mail@example.invalid' } } };
    } },
  };
  const native = async method => {
    if (method === 'beginProviderReturn') return { kind: 'app' };
    const next = callback;
    callback = null;
    return next;
  };
  const storage = {
    getItem: async key => values.get(key),
    setItem: async (key, value) => values.set(key, value),
    removeItem: async key => values.delete(key),
  };
  const open = () => {
    globalThis.document = new EventTarget();
    globalThis.window = Object.assign(new EventTarget(), {
      nimbraOpenExternal: async url => assert.equal(new URL(url).searchParams.get('state'), attempt),
      setTimeout: () => 1, clearTimeout: () => {},
    });
    return installProviderReturn({ client, storage, native, report() {}, connected: async (...args) => completed.push(args) });
  };
  const tick = async () => {
    window.dispatchEvent(new Event('nimbraProviderReturn'));
    await new Promise(resolve => setImmediate(resolve));
  };
  const proof = 'p'.repeat(43), receipt = 'r'.repeat(43);
  try {
    let flow = open();
    await flow.restore(user);
    await flow.begin('mail', 'google', proof);
    assert.deepEqual(calls[0].body.returnTo, { kind: 'app' });
    const previous = attempt;
    attempt = 'b'.repeat(43);
    await flow.begin('mail', 'google', proof);
    flow = open();
    await flow.restore(user);
    callback = { resource: 'calendar', provider: 'google', receipt, attempt };
    await tick();
    callback = { resource: 'mail', provider: 'google', receipt, attempt: previous };
    await tick();
    callback = { resource: 'mail', provider: 'google', cancelled: true, attempt: previous };
    await tick();
    assert.equal(calls.length, 2);
    assert.equal(values.size, 1);
    callback = { resource: 'mail', provider: 'google', receipt, attempt };
    await tick();
    assert.deepEqual(calls[2], { service: 'mail-api', body: { action: 'oauth.finish', proof, receipt } });
    assert.equal(completed.length, 1);
    assert.equal(completed[0][2], 'first');
    assert.equal(values.size, 0);
    await flow.begin('mail', 'google', proof);
    user = 'another';
    await flow.restore(user);
    callback = { resource: 'mail', provider: 'google', receipt, attempt };
    await tick();
    assert.equal(completed.length, 1);
    assert.equal(values.size, 0);
  } finally { delete globalThis.window; delete globalThis.document; }
});

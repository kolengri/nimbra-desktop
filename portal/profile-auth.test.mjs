import test from 'node:test';
import assert from 'node:assert/strict';
import { AuthClient } from '@supabase/supabase-js';
import { createConfirmationAdapter, createConfirmationProbe, createConfirmationWait } from './profile-auth.js';

const email = 'reader@example.invalid';
const credentials = { email, password: 'fixture-password' };
const waiting = { error: { code: 'email_not_confirmed', status: 400 } };

function deferred() {
  let resolve;
  const promise = new Promise(done => { resolve = done; });
  return { promise, resolve };
}

function session(address = email, id = 'reader') {
  const exp = Math.floor(Date.now() / 1000) + 3600;
  const encode = value => Buffer.from(JSON.stringify(value)).toString('base64url');
  return {
    access_token: [encode({ alg: 'ES256' }), encode({ exp, sub: id, session_id: id + '-session' }), 'AA'].join('.'),
    refresh_token: 'fixture-refresh-' + id, expires_at: exp, expires_in: 3600, token_type: 'bearer',
    user: { id, email: address, email_confirmed_at: '2026-01-01T00:00:00Z' },
  };
}

function harness({ probe = async () => waiting, acceptSession = async () => true } = {}) {
  let now = 0, serial = 0, visible = true;
  const timers = new Map(), states = [], attempts = [];
  const wait = createConfirmationWait({
    probe: (...args) => { attempts.push(now); return probe(...args); },
    acceptSession, onState: state => states.push(state), isVisible: () => visible,
    timing: {
      ttlMs: 200, manualIntervalMs: 5, backoffMs: [10, 20, 40], rateLimitMs: 60,
      now: () => now,
      setTimer(fn, delay) { timers.set(++serial, { fn, at: now + delay }); return serial; },
      clearTimer(id) { timers.delete(id); },
    },
  });
  async function advance(to) {
    for (;;) {
      const first = [...timers.entries()].sort((a, b) => a[1].at - b[1].at)[0];
      if (!first || first[1].at > to) break;
      timers.delete(first[0]);
      now = first[1].at;
      await first[1].fn();
    }
    now = to;
  }
  return { wait, advance, attempts, timers, states, state: () => states.at(-1)?.state, visible: value => { visible = value; } };
}

test('link wait backs off, pauses while hidden, and checks immediately on a visible return', async () => {
  let confirmed = false, accepted;
  const h = harness({
    probe: async () => confirmed ? { data: { session: session() } } : waiting,
    acceptSession: async (value, current) => { assert.ok(current()); accepted = value; return true; },
  });
  assert.equal(h.states.length, 0); // A cold start has no signup credentials or polling.
  h.wait.start(credentials);
  assert.equal(h.state(), 'waiting');
  await h.advance(31);
  assert.deepEqual(h.attempts, [10, 30]);
  h.visible(false); await h.wait.check();
  await h.advance(130);
  assert.deepEqual(h.attempts, [10, 30]);
  confirmed = true;
  h.visible(true);
  await Promise.all([h.wait.check(), h.wait.check(), h.wait.check()]);
  assert.deepEqual(h.attempts, [10, 30, 130]);
  assert.equal(h.state(), 'confirmed');
  assert.equal(accepted.user.email, email);
  assert.equal(h.timers.size, 0);
  assert.ok(h.states.every(event => Object.keys(event).sort().join() === 'email,state'));
});

test('manual checks are throttled and cannot bypass a server rate limit', async () => {
  let n = 0;
  const h = harness({ probe: async () => ++n === 1 ?
    { error: { status: 429 }, retryAfterMs: 80 } : waiting });
  h.wait.start(credentials);
  await h.wait.check();
  assert.equal(h.state(), 'rate_limited');
  // A new signup in the same controller cannot bypass an outstanding server limit.
  h.wait.start(credentials);
  await h.advance(79); await h.wait.check();
  assert.deepEqual(h.attempts, [0]);
  await h.advance(80);
  await Promise.all(Array.from({ length: 10 }, () => h.wait.check()));
  assert.deepEqual(h.attempts, [0, 80]);
  await h.advance(85);
  assert.deepEqual(h.attempts, [0, 80, 85]);
  await h.wait.cancel();
});

test('expiry clears a hidden wait, and late responses cannot adopt after expiry', async () => {
  const pending = deferred(), started = deferred();
  let signal;
  const h = harness({ probe: (_, s) => { signal = s; started.resolve(); return pending.promise; },
    acceptSession: () => assert.fail('expired session transfer') });
  h.wait.start(credentials);
  const check = h.wait.check();
  await started.promise;
  h.visible(false); await h.wait.check();
  await h.advance(200);
  assert.equal(h.state(), 'expired');
  assert.ok(signal.aborted);
  pending.resolve({ data: { session: session() } });
  await check;
  h.visible(true); await h.wait.check();
  assert.equal(h.timers.size, 0);
  assert.equal(h.attempts.length, 1);
});

test('changing email invalidates the first response and serializes the next probe', async () => {
  const first = deferred(), started = deferred();
  let firstSignal;
  const seen = [], accepts = [];
  const h = harness({
    probe: (creds, signal) => {
      seen.push(creds.email);
      if (seen.length === 1) { firstSignal = signal; started.resolve(); return first.promise; }
      return { data: { session: session(creds.email, 'next') } };
    },
    acceptSession: async value => { accepts.push(value.user.email); return true; },
  });
  h.wait.start(credentials);
  const old = h.wait.check();
  await started.promise;
  await h.wait.cancel(); // A pending probe has no access to the primary auth client.
  const next = 'other@example.invalid';
  h.wait.start({ ...credentials, email: next });
  const queued = h.wait.check();
  assert.ok(firstSignal.aborted);
  assert.deepEqual(seen, [email]);
  first.resolve({ data: { session: session() } });
  await Promise.all([old, queued]);
  await h.advance(0);
  assert.deepEqual(seen, [email, next]);
  assert.deepEqual(accepts, [next]);
  assert.equal(h.state(), 'confirmed');
});

test('network failures retry, bad credentials and unexpected authentication failures stop', async () => {
  for (const [result, state, terminal] of [
    [{ error: { name: 'AuthRetryableFetchError', status: 0 } }, 'offline', false],
    [{ error: { code: 'invalid_credentials', status: 400 } }, 'invalid_credentials', true],
    [{ error: { status: 401 } }, 'error', true],
    [{ data: { session: session('different@example.invalid') } }, 'error', true],
    [{ data: { session: { ...session(), user: { id: 'reader', email } } } }, 'error', true],
  ]) {
    const h = harness({ probe: async () => result, acceptSession: () => assert.fail('unexpected transfer') });
    h.wait.start(credentials);
    await h.wait.check();
    assert.equal(h.state(), state);
    await h.advance(80);
    assert.equal(h.attempts.length === 1, terminal);
    await h.wait.cancel();
    assert.equal(h.timers.size, 0);
  }
});

const response = (data, status = 200, extra = {}) => new Response(JSON.stringify(data), {
  status, headers: { 'Content-Type': 'application/json', 'X-Supabase-Api-Version': '2024-01-01', ...extra },
});

function primary(fetchUser, { beforeWrite = () => {}, lookupTimeoutMs } = {}) {
  const values = new Map(), writes = [], events = [];
  const key = 'fixture-auth';
  const adapter = createConfirmationAdapter({
    key, url: 'https://auth.example.invalid', lookupTimeoutMs,
    storage: {
      getItem: name => values.get(name) ?? null,
      setItem: async (name, value) => { await beforeWrite(name, value); writes.push(name); values.set(name, value); },
      removeItem: name => values.delete(name),
    },
    fetchRequest: async (input, init) => {
      assert.equal(new URL(input).pathname, '/auth/v1/user');
      return response(await fetchUser(init.headers.Authorization, init.signal));
    },
  });
  const auth = new AuthClient({
    url: 'https://auth.example.invalid/auth/v1', headers: { apikey: 'fixture' },
    persistSession: true, storage: adapter.storage, storageKey: key, skipAutoInitialize: true,
    detectSessionInUrl: false, autoRefreshToken: false, fetch: adapter.fetch,
  });
  auth.onAuthStateChange((event, value) => { events.push([event, value?.user.id]); });
  return { auth, values, writes, events, key, store: adapter.storage, acceptSession: adapter.accept.bind(null, auth) };
}

test('real SDK probes and adopts only after link confirmation, through independent storage', async t => {
  const verified = session(), calls = [];
  const main = primary(() => verified.user);
  t.after(() => main.auth.dispose());
  const probe = createConfirmationProbe('https://auth.example.invalid', 'fixture-publishable', async (input, init) => {
    const url = new URL(input);
    assert.equal(url.origin, 'https://auth.example.invalid');
    assert.equal(url.pathname, '/auth/v1/token');
    assert.equal(url.searchParams.get('grant_type'), 'password');
    assert.equal(init.redirect, 'error');
    assert.equal(init.headers.apikey, 'fixture-publishable');
    assert.equal(JSON.parse(init.body).email, email);
    calls.push(url.pathname);
    if (calls.length === 1) return response({ code: 'email_not_confirmed', msg: 'not confirmed' }, 400);
    return response(verified);
  });
  const h = harness({ probe, acceptSession: main.acceptSession });
  h.wait.start(credentials);
  await h.wait.check();
  assert.equal(h.state(), 'waiting');
  assert.equal(main.values.size, 0);
  await h.advance(7);
  await h.wait.check();
  assert.equal(h.state(), 'confirmed');
  assert.equal(calls.length, 2);
  assert.deepEqual(main.writes, [main.key]);
  assert.equal((await main.auth.getSession()).data.session.user.id, verified.user.id);
  assert.deepEqual(main.events.filter(([event]) => event === 'SIGNED_IN'), [['SIGNED_IN', verified.user.id]]);
  assert.ok(!main.values.get(main.key).includes(credentials.password));
});

test('the real probe reports Retry-After and aborts its isolated fetch', async () => {
  const controller = new AbortController();
  const started = deferred();
  let count = 0;
  const probe = createConfirmationProbe('https://auth.example.invalid', 'fixture', async (_, init) => {
    if (++count === 1) return response({ msg: 'slow down' }, 429, { 'Retry-After': '95' });
    started.resolve();
    return new Promise((_, reject) => init.signal.addEventListener('abort', () => reject(new Error('aborted')), { once: true }));
  });
  assert.equal((await probe(credentials, controller.signal)).retryAfterMs, 95_000);
  const pending = probe(credentials, controller.signal);
  await started.promise;
  controller.abort();
  assert.equal((await pending).error.status, 0);
});

test('real SDK transfer refuses an existing login and cancellation during its user lookup', async t => {
  const entered = deferred(), user = deferred();
  const main = primary(() => { entered.resolve(); return user.promise; });
  t.after(() => main.auth.dispose());
  const h = harness({ probe: async () => ({ data: { session: session() } }), acceptSession: main.acceptSession });
  h.wait.start(credentials);
  const check = h.wait.check();
  await entered.promise;
  const retired = h.wait.cancel();
  user.resolve(session().user);
  await Promise.all([check, retired]);
  assert.equal(h.state(), 'cancelled');
  assert.equal(main.values.size, 0);
  assert.equal(main.events.some(([event]) => event === 'SIGNED_IN'), false);

  const other = session('other@example.invalid', 'other');
  await main.store.setItem(main.key, JSON.stringify(other));
  h.wait.start(credentials); await h.wait.check();
  assert.equal(h.state(), 'cancelled');
  assert.equal((await main.auth.getSession()).data.session.user.id, 'other');
});

test('a concurrent primary login wins while the verified signup session is being transferred', async t => {
  const entered = deferred(), user = deferred();
  const main = primary(() => { entered.resolve(); return user.promise; });
  t.after(() => main.auth.dispose());
  const h = harness({ probe: async () => ({ data: { session: session() } }), acceptSession: main.acceptSession });
  h.wait.start(credentials);
  const check = h.wait.check();
  await entered.promise;
  const other = session('other@example.invalid', 'other');
  await main.store.setItem(main.key, JSON.stringify(other));
  user.resolve(session().user);
  await check;
  assert.equal(h.state(), 'cancelled');
  assert.deepEqual(main.writes, [main.key]);
  assert.equal((await main.auth.getSession()).data.session.user.id, 'other');
});

test('cancellation during an asynchronous native write drains before a queued login', async t => {
  const entered = deferred(), release = deferred();
  const main = primary(() => session().user, { beforeWrite: async () => { entered.resolve(); await release.promise; } });
  t.after(() => main.auth.dispose());
  const h = harness({ probe: async () => ({ data: { session: session() } }), acceptSession: main.acceptSession });
  h.wait.start(credentials);
  const check = h.wait.check();
  await entered.promise;
  const cancelled = h.wait.cancel();
  const other = session('other@example.invalid', 'other');
  const login = main.store.setItem(main.key, JSON.stringify(other));
  release.resolve();
  await Promise.all([check, cancelled, login]);
  assert.equal(h.state(), 'cancelled');
  assert.equal((await main.auth.getSession()).data.session.user.id, 'other');
  assert.equal(main.events.some(([event]) => event === 'SIGNED_IN'), false);
});

test('confirmation finishing while hidden waits for a new visible probe', async () => {
  const started = deferred(), reply = deferred();
  let requests = 0, accepted = 0;
  const h = harness({
    probe: async () => {
      if (++requests === 1) { started.resolve(); await reply.promise; }
      return { data: { session: session() } };
    },
    acceptSession: async () => { accepted++; return true; },
  });
  h.wait.start(credentials);
  const check = h.wait.check();
  await started.promise;
  h.visible(false); await h.wait.check();
  reply.resolve(); await check;
  assert.equal(accepted, 0);
  assert.equal(h.state(), 'waiting');
  await h.advance(50); assert.equal(requests, 1);
  h.visible(true); await h.wait.check();
  assert.equal(requests, 2);
  assert.equal(accepted, 1);
});

test('the account returned by the primary SDK must match the confirmed probe identity', async t => {
  const main = primary(() => session('other@example.invalid', 'different').user);
  t.after(() => main.auth.dispose());
  const h = harness({ probe: async () => ({ data: { session: session() } }), acceptSession: main.acceptSession });
  h.wait.start(credentials);
  await h.wait.check();
  assert.equal(h.state(), 'error');
  assert.equal(main.values.size, 0);
  assert.equal(main.events.some(([event]) => event === 'SIGNED_IN'), false);
});

test('retiring a workspace aborts the stalled primary lookup before the next signup', { timeout: 1_000 }, async t => {
  const started = deferred(), next = session('second@example.invalid', 'second');
  let lookup;
  const main = primary((authorization, signal) => {
    if (authorization === 'Bearer ' + next.access_token) return next.user;
    lookup = signal;
    started.resolve();
    return new Promise((_, reject) => signal.addEventListener('abort', () => reject(signal.reason), { once: true }));
  });
  t.after(() => main.auth.dispose());
  const h = harness({ probe: async creds => ({ data: { session: creds.email === email ? session() : next } }),
    acceptSession: main.acceptSession });
  h.wait.start(credentials);
  const old = h.wait.check();
  await started.promise;
  await h.wait.cancel();
  await old;
  assert.ok(lookup.aborted);
  assert.equal(main.values.size, 0);
  h.wait.start({ ...credentials, email: next.user.email });
  await h.wait.check();
  assert.equal(h.state(), 'confirmed');
  assert.deepEqual(main.events.filter(([event]) => event === 'SIGNED_IN'), [['SIGNED_IN', next.user.id]]);
});

test('a stalled primary lookup times out and can retry without a storage write', { timeout: 1_000 }, async t => {
  let calls = 0;
  const main = primary((_, signal) => {
    if (++calls === 2) return session().user;
    return new Promise((_, reject) => signal.addEventListener('abort', () => reject(signal.reason), { once: true }));
  }, { lookupTimeoutMs: 20 });
  t.after(() => main.auth.dispose());
  const h = harness({ probe: async () => ({ data: { session: session() } }), acceptSession: main.acceptSession });
  h.wait.start(credentials);
  await h.wait.check();
  assert.equal(h.state(), 'offline');
  assert.equal(main.values.size, 0);
  await h.advance(20);
  assert.equal(h.state(), 'confirmed');
});

// Password confirmation belongs to the foreground signup intent. The probe never uses
// the workspace auth store. Only the verified session goes through the primary SDK.
import { AuthClient } from '@supabase/supabase-js';

const superseded = new Error('Confirmation superseded');
let probeId = 0;

export function createConfirmationProbe(url, publishableKey, fetchRequest = globalThis.fetch) {
  const clients = new WeakMap();
  function forIntent(signal) {
    if (clients.has(signal)) return clients.get(signal);
    const entry = {};
    entry.auth = new AuthClient({
      url: new URL('/auth/v1', url).href,
      headers: { apikey: publishableKey },
      storageKey: 'nimbra-confirmation-' + ++probeId,
      persistSession: false, autoRefreshToken: false, detectSessionInUrl: false,
      skipAutoInitialize: true,
      fetch: async (input, init) => {
        const response = await fetchRequest(input, { ...init, signal: entry.request, redirect: 'error' });
        if (response.status === 429) {
          const value = response.headers.get('Retry-After');
          if (value) entry.retryAfterMs = /^\d+$/.test(value) ? Number(value) * 1000 : Date.parse(value) - Date.now();
        }
        return response;
      },
    });
    entry.dispose = () => {
      clients.delete(signal);
      signal.removeEventListener('abort', entry.dispose);
      void entry.auth.dispose();
    };
    signal.addEventListener('abort', entry.dispose, { once: true });
    clients.set(signal, entry);
    return entry;
  }
  return async (credentials, signal) => {
    if (signal.aborted) throw superseded;
    const entry = forIntent(signal);
    const request = new AbortController();
    const abort = () => request.abort();
    signal.addEventListener('abort', abort, { once: true });
    const timer = setTimeout(abort, 15_000);
    entry.request = request.signal;
    entry.retryAfterMs = 0;
    try {
      const result = await entry.auth.signInWithPassword(credentials);
      // A successful client has an in-memory copy of the session. Drop the
      // client immediately, even when the page became hidden during the probe.
      if (result.data.session && clients.has(signal)) entry.dispose();
      return { data: result.data, error: result.error, retryAfterMs: entry.retryAfterMs };
    } finally {
      clearTimeout(timer);
      signal.removeEventListener('abort', abort);
      entry.request = undefined;
    }
  };
}

// Read the SDK's session ID solely to recognize rotation of this verified session during
// adoption. Authentication is still performed by Supabase's signInWithPassword/setSession.
function sessionId(token) {
  try {
    const payload = JSON.parse(atob(token.split('.')[1].replace(/-/g, '+').replace(/_/g, '/')));
    return typeof payload.session_id === 'string' && payload.session_id || undefined;
  } catch { return undefined; }
}

export function createConfirmationAdapter({ storage, url, key = 'nimbra-auth',
  fetchRequest = globalThis.fetch, lookupTimeoutMs = 15_000 }) {
  const userEndpoint = new URL('/auth/v1/user', url).href;
  let pending;
  let writes = Promise.resolve();
  function serial(write) {
    const result = writes.then(write);
    writes = result.catch(() => {});
    return result;
  }
  const wrapped = {
    getItem(name) {
      return name === key ? writes.then(() => storage.getItem(name)) : storage.getItem(name);
    },
    setItem(name, raw) {
      if (name !== key) return storage.setItem(name, raw);
      return serial(async () => {
        const guard = pending;
        if (!guard) return storage.setItem(key, raw);
        const value = JSON.parse(raw);
        if (!guard.matches(value)) return storage.setItem(key, raw);
        if (!guard.verified(value.user)) throw new Error('The confirmed account changed.');
        // setSession awaits a user lookup. A different login or cancellation may
        // have won since the acceptor's initial getSession.
        const existing = await storage.getItem(key);
        if (existing != null || !guard.current()) throw superseded;
        await storage.setItem(key, raw);
        if (!guard.current()) {
          // Native storage is asynchronous. Suppress the SDK SIGNED_IN event and
          // finish rollback before the next queued primary storage mutation.
          if (await storage.getItem(key) === raw) await storage.removeItem(key);
          throw superseded;
        }
        guard.commit();
      });
    },
    removeItem(name) {
      return name === key ? serial(() => storage.removeItem(name)) : storage.removeItem(name);
    },
  };
  // The SDK exposes fetch at client creation but not a signal on setSession.
  // Only its user lookup for this exact transfer belongs to the signup intent.
  function fetch(input, init) {
    const guard = pending;
    if (guard && input === userEndpoint && init?.method === 'GET' &&
        new Headers(init.headers).get('authorization') === 'Bearer ' + guard.token) {
      return fetchRequest(input, { ...init, signal: guard.request.signal });
    }
    return fetchRequest(input, init);
  }

  async function accept(auth, session, current, onCommit, signal) {
    const { data, error } = await auth.getSession();
    if (error) throw error;
    if (!current() || signal.aborted || data.session || pending) return false;
    const id = sessionId(session.access_token);
    if (!id) throw new Error('The confirmed session has no session ID.');
    // A verified password probe issues a fresh access token. Leave rotation to
    // normal signed-in sessions instead of entering the SDK's refresh retry loop.
    if (!(session.expires_at * 1000 > Date.now() + lookupTimeoutMs)) {
      throw new TypeError('The confirmation session expired. Checking again.');
    }

    const request = new AbortController();
    const abort = () => request.abort();
    signal.addEventListener('abort', abort, { once: true });
    const timer = setTimeout(abort, lookupTimeoutMs);
    let committed = false;
    pending = {
      current, token: session.access_token, request,
      commit() { committed = true; onCommit(); },
      matches: value => value.access_token === session.access_token || sessionId(value.access_token) === id,
      verified: user => user?.id === session.user.id && Boolean(user.email_confirmed_at) &&
        user.email?.toLowerCase() === session.user.email.toLowerCase(),
    };
    try {
      const result = await auth.setSession({
        access_token: session.access_token, refresh_token: session.refresh_token,
      });
      if (result.error) throw result.error;
      return committed;
    } catch (error) {
      if (error === superseded || signal.aborted) return false;
      if (request.signal.aborted) throw new TypeError('The confirmation lookup timed out.');
      throw error;
    } finally {
      clearTimeout(timer);
      signal.removeEventListener('abort', abort);
      pending = undefined;
    }
  }

  return { storage: wrapped, fetch, accept };
}

const defaults = {
  ttlMs: 15 * 60_000, backoffMs: [15_000, 30_000, 60_000, 120_000],
  manualIntervalMs: 15_000, rateLimitMs: 60_000,
  now: Date.now, setTimer: setTimeout, clearTimer: clearTimeout,
};

export function createConfirmationWait({ probe, acceptSession, onState, isVisible, timing = {} }) {
  const { ttlMs, backoffMs, manualIntervalMs, rateLimitMs, now, setTimer, clearTimer } = { ...defaults, ...timing };
  let active;
  let flight;
  let checkingIntent;
  let transfer;
  let rateLimitUntil = 0;

  function emit(intent, state) {
    onState({ state, email: intent.email });
  }

  function waitForReturn(intent) {
    intent.next = now() + manualIntervalMs;
    emit(intent, 'waiting');
  }

  function finish(intent, state) {
    if (!intent || active !== intent) return;
    active = undefined;
    clearTimer(intent.wake);
    clearTimer(intent.expiry);
    intent.password = undefined;
    intent.abort.abort();
    emit(intent, state);
  }

  function live(intent) {
    if (active !== intent) return false;
    if (now() >= intent.deadline) finish(intent, 'expired');
    return active === intent;
  }

  function schedule(intent) {
    clearTimer(intent.wake);
    if (!live(intent) || !isVisible() || flight) return;
    const at = Math.max(intent.next, rateLimitUntil);
    if (at < intent.deadline) intent.wake = setTimer(() => launch(intent), Math.max(0, at - now()));
  }

  function refused(intent, error, retryAfterMs) {
    if (error?.code === 'invalid_credentials') return finish(intent, 'invalid_credentials');
    let state;
    if (error?.status === 429 || error?.code === 'over_request_rate_limit') {
      rateLimitUntil = now() + Math.max(rateLimitMs, Number.isFinite(retryAfterMs) ? retryAfterMs : 0);
      state = 'rate_limited';
    } else if (error?.code === 'email_not_confirmed') state = 'waiting';
    else if (error instanceof TypeError || error?.name === 'AuthRetryableFetchError' ||
             error?.status === 0 || error?.status >= 500) state = 'offline';
    else return finish(intent, 'error');
    intent.step = Math.min(intent.step + 1, backoffMs.length - 1);
    intent.next = now() + backoffMs[intent.step];
    emit(intent, state);
  }

  async function attempt(intent) {
    if (!live(intent) || !isVisible()) return;
    emit(intent, 'checking');
    if (!live(intent) || !isVisible()) return;
    intent.last = now();
    try {
      const result = await probe({ email: intent.email, password: intent.password }, intent.abort.signal);
      if (!live(intent)) return;
      if (result.error) return refused(intent, result.error, result.retryAfterMs);
      const session = result.data?.session;
      if (!session?.access_token || !session.refresh_token || !session.user?.id ||
          !session.user.email_confirmed_at ||
          session.user.email?.toLowerCase() !== intent.email.toLowerCase()) return finish(intent, 'error');
      if (!isVisible()) return waitForReturn(intent);
      const current = () => live(intent) && isVisible();
      // Install the drain promise before entering the callback. cancel() can be
      // called from lifecycle handlers while the primary client is fetching its user.
      transfer = Promise.resolve().then(() => current() &&
        acceptSession(session, current, () => finish(intent, 'confirmed'), intent.abort.signal));
      const accepted = await transfer;
      if (!live(intent)) return;
      if (!isVisible()) return waitForReturn(intent);
      finish(intent, accepted ? 'confirmed' : 'cancelled');
    } catch (error) {
      if (live(intent)) refused(intent, error);
    } finally {
      transfer = undefined;
    }
  }

  function launch(intent) {
    if (!live(intent) || !isVisible() || flight) return flight;
    if (now() < Math.max(intent.next, rateLimitUntil)) { schedule(intent); return; }
    clearTimer(intent.wake);
    checkingIntent = intent;
    flight = Promise.resolve().then(() => attempt(intent)).finally(() => {
      flight = undefined;
      checkingIntent = undefined;
      if (active) schedule(active);
    });
    return flight;
  }

  return {
    start({ email, password }) {
      finish(active, 'cancelled');
      if (typeof email !== 'string' || !email.trim() || typeof password !== 'string' || !password) {
        throw new TypeError('An email address and password are required.');
      }
      const intent = { email: email.trim(), password, abort: new AbortController(), deadline: now() + ttlMs,
        next: now() + backoffMs[0], last: -Infinity, step: 0 };
      active = intent;
      intent.expiry = setTimer(() => finish(intent, 'expired'), ttlMs);
      emit(intent, 'waiting');
      schedule(intent);
    },
    async check() {
      const intent = active;
      if (!intent || !live(intent)) return;
      if (!isVisible()) { clearTimer(intent.wake); return; }
      if (checkingIntent === intent) return flight;
      intent.next = Math.min(intent.next, Math.max(now(), intent.last + manualIntervalMs));
      if (flight) return flight;
      if (now() >= Math.max(intent.next, rateLimitUntil)) await launch(intent);
      else schedule(intent);
    },
    cancel() {
      finish(active, 'cancelled');
      return transfer?.then(() => {}, () => {}) ?? Promise.resolve();
    },
  };
}

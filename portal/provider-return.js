// The private workspace stores the device proof. The provider returns a separate
// one-use receipt through the operating system. Both must reach the same profile.
const pendingKey = 'nimbra-auth-provider-pending';
const lifetime = 10 * 60 * 1000;

async function invoke(client, resource, action, fields) {
  const { data, error } = await client.functions.invoke(resource + '-api', { body: { action, ...fields } });
  if (!error) return data;
  const details = await error.context?.json?.().catch(() => undefined);
  const failure = new Error(details?.error?.message || details?.message || 'The provider could not be connected.');
  failure.retryable = !error.context || error.context.status >= 500;
  throw failure;
}

export function installProviderReturn({ client, native, storage, report, connected }) {
  let pending;
  let timer;
  let starting = false;
  let checking = false;
  let epoch = 0;
  let sessionUser = null;
  let writes = Promise.resolve();
  const persist = value => {
    const encoded = value ? JSON.stringify(value) : null;
    writes = writes.catch(() => {}).then(() => encoded ? storage.setItem(pendingKey, encoded) : storage.removeItem(pendingKey));
    return writes;
  };
  const clear = async () => {
    window.clearTimeout(timer);
    pending = undefined;
    await persist(null);
  };
  const schedule = (ms = 1500) => {
    window.clearTimeout(timer);
    if (pending && !window.nimbraBackground) timer = window.setTimeout(check, ms);
  };

  async function check() {
    if (!pending || checking || starting || window.nimbraBackground) return;
    const job = pending;
    const run = epoch;
    checking = true;
    let delay = 1500;
    try {
      if (job.expires <= Date.now() || sessionUser !== job.user) { await clear(); return; }
      if (!job.receipt) {
        const callback = await native('takeProviderReturn');
        if (run !== epoch || !callback || callback.resource !== job.resource ||
            callback.provider !== job.provider || callback.attempt !== job.attempt) return;
        if (callback.cancelled) { await clear(); report('Connection cancelled.'); return; }
        if (!/^[\w-]{43}$/.test(callback.receipt)) return;
        job.receipt = callback.receipt;
        await persist(job);
      }
      const { data } = await client.auth.getSession();
      if (run !== epoch || data.session?.user.id !== job.user) return;
      const result = await invoke(client, job.resource, 'oauth.finish', { proof: job.proof, receipt: job.receipt });
      if (run !== epoch) return;
      await clear();
      if (run === epoch) await connected(job.resource, result, job.user);
    } catch (error) {
      if (run !== epoch) return;
      if (error.retryable === false) await clear();
      delay = 10000;
      report(error.message);
    } finally { checking = false; schedule(delay); }
  }

  window.addEventListener('nimbraProviderReturn', () => { void check(); });
  document.addEventListener('visibilitychange', () => {
    if (document.visibilityState === 'visible') void check();
  });

  async function restore(user) {
    const run = ++epoch;
    sessionUser = user;
    pending = undefined;
    window.clearTimeout(timer);
    if (!user) { await clear(); return; }
    await writes;
    const encoded = await storage.getItem(pendingKey);
    if (run !== epoch || !encoded) return;
    let value;
    try { value = JSON.parse(encoded); } catch { await clear(); return; }
    if (!value || value.user !== user || value.expires <= Date.now()
      || !['mail', 'calendar'].includes(value.resource) || !['google', 'microsoft'].includes(value.provider)
      || !/^[\w-]{43}$/.test(value.proof) || !/^[\w-]{43}$/.test(value.attempt)) { await clear(); return; }
    pending = value;
    schedule(0);
  }

  async function begin(resource, provider, proof) {
    if (starting || checking) throw new Error('A provider connection is in progress. Try again in a moment.');
    if (!sessionUser) throw new Error('Sign in to your Nimbra profile first.');
    const run = ++epoch;
    starting = true;
    try {
      const returnTo = await native('beginProviderReturn', { resource, provider });
      const { url } = await invoke(client, resource, 'oauth.begin', { provider, proof, returnTo });
      if (run !== epoch) return;
      const parsed = new URL(url);
      const origin = provider === 'google' ? 'https://accounts.google.com' : 'https://login.microsoftonline.com';
      if (parsed.origin !== origin || parsed.username || parsed.password) throw new Error('Unexpected authorization address.');
      const attempt = parsed.searchParams.get('state');
      if (!/^[\w-]{43}$/.test(attempt)) throw new Error('Invalid authorization state.');
      pending = { resource, provider, attempt, proof, user: sessionUser, expires: Date.now() + lifetime };
      await persist(pending);
      if (run !== epoch) return;
      await window.nimbraOpenExternal(parsed.href);
      report('Finish signing in with ' + (provider === 'google' ? 'Google' : 'Microsoft') + '.');
    } catch (error) {
      if (run === epoch) await clear();
      throw error;
    } finally { starting = false; schedule(); }
  }
  return { restore, begin };
}

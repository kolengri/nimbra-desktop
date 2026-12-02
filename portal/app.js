import { installProviderReturn } from './provider-return.js';
import { mountAuth } from './auth-view.js';
import { createConfirmationAdapter, createConfirmationProbe } from './profile-auth.js';
import { mountMail } from './mail.js';
import { createClient } from '@supabase/supabase-js';
import { mountCalendar } from './calendar/index.js';
import { requestId } from './calendar/ui.js';
import { createAssistantCalendar } from './assistant-calendar.js';

const byId = (id) => document.getElementById(id);
const status = (message) => { byId('status').textContent = message; };
const host = window.NimbraAndroid ?? window.ipc;
const pending = new Map();
let serial = 0;
window.nimbraReply = (id, ok, value) => {
  const request = pending.get(id);
  if (!request) return;
  pending.delete(id);
  clearTimeout(request.timer);
  if (ok) request.resolve(value);
  else request.reject(new Error(String(value)));
};
function native(method, args = {}) {
  if (!host) return Promise.reject(new Error('Open this screen from the Nimbra app.'));
  const id = ++serial;
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => window.nimbraReply(id, false, 'The device did not respond.'), 70000);
    pending.set(id, { resolve, reject, timer });
    try { host.postMessage(JSON.stringify({ id, method, ...args })); }
    catch { window.nimbraReply(id, false, 'The device connection closed.'); }
  });
}
window.nimbraOpenExternal = async (value) => {
  const url = new URL(value);
  if (url.protocol !== 'https:' || !['accounts.google.com', 'login.microsoftonline.com'].includes(url.hostname) || url.username || url.password) {
    throw new Error('Unrecognized sign-in provider.');
  }
  if (host) await native('openProvider', { url: url.href });
  else window.open(url.href, '_blank', 'noopener,noreferrer');
};

const storage = host ? {
  getItem: (key) => native('storageGet', { key }),
  setItem: (key, value) => native('storageSet', { key, value }),
  removeItem: (key) => native('storageRemove', { key }),
} : window.sessionStorage;

async function start() {
  if (!NIMBRA_ENDPOINT) {
    document.body.dataset.page = 'workspace';
    status('This build has no sync service configured. Set the Supabase project URL and publishable key when building Nimbra.');
    return;
  }
  const confirmation = createConfirmationAdapter({ storage, url: NIMBRA_ENDPOINT });
  const client = createClient(NIMBRA_ENDPOINT, NIMBRA_PUBLIC_KEY, {
    global: { fetch: confirmation.fetch },
    auth: { storage: confirmation.storage, storageKey: 'nimbra-auth', detectSessionInUrl: false },
  });
  const authView = mountAuth(client.auth, createConfirmationProbe(NIMBRA_ENDPOINT, NIMBRA_PUBLIC_KEY),
    confirmation.accept.bind(null, client.auth));
  let activeUser;
  let chooseMailProvider;
  async function consumeProviderIntent() {
    if (!host || !chooseMailProvider || !activeUser || window.nimbraBackground) return;
    const run = generation;
    try {
      const provider = await native('takeProviderIntent');
      if (run === generation && ['google', 'microsoft'].includes(provider)) chooseMailProvider?.(provider);
    } catch { /* Older hosts can still open the provider using the workspace buttons. */ }
  }
  window.addEventListener('nimbraProviderIntent', consumeProviderIntent);
  let cleanup;
  let generation = 0;
  let runningSync;
  let draining = false;
  const settingNames = {
    theme: 'appearance', original_view: 'message display', load_images: 'remote images',
    dark_emails: 'dark email colors', newest_first: 'message order', subject_own_line: 'subject layout',
    mark_read: 'mark as read', undo_send: 'undo send', quote_replies: 'quoted replies', reader_text: 'reader text size',
  };
  const showPreferenceConflicts = (keys = []) => {
    const names = [...new Set(keys)].filter(key => Object.hasOwn(settingNames, key)).map(key => settingNames[key]);
    byId('preference-conflict').hidden = !names.length;
    byId('conflict-fields').textContent = names.length
      ? 'You changed ' + names.join(', ') + ' during restore. Those edits are kept on this device. Choose below to replace them with the saved profile values.'
      : '';
  };
  const reconcile = async (action, enrollments) => {
    byId('restore').disabled = byId('enroll').disabled = byId('use-profile').disabled = true;
    const run = generation;
    try {
      const { data, error } = await client.auth.getSession();
      if (error || !data.session || data.session.user.id !== activeUser) throw new Error('Please sign in again.');
      let mailError;
      try { await native('mailSession', { userId: data.session.user.id, accessToken: data.session.access_token }); }
      catch (error) { mailError = error; }
      const result = await native('sync', { action, enrollments, userId: data.session.user.id, accessToken: data.session.access_token });
      if (run === generation) {
        const summary = typeof result === 'string' ? result : result?.summary;
        showPreferenceConflicts(result?.preferenceConflicts);
        status([summary || 'Your device is up to date.',
          mailError ? 'Google and Microsoft mailboxes could not be refreshed.' : ''].filter(Boolean).join(' '));
      }
    } catch (error) {
      if (run === generation) status(error.message);
    } finally { byId('restore').disabled = byId('enroll').disabled = byId('use-profile').disabled = false; }
  };
  const sync = (action, enrollments = []) => {
    if (runningSync) {
      if (action === 'sync') return runningSync;
      const run = generation;
      return runningSync.then(() => run === generation && !window.nimbraBackground ? sync(action, enrollments) : undefined);
    }
    runningSync = reconcile(action, enrollments).finally(() => { runningSync = undefined; });
    return runningSync;
  };
  const finishBackground = async () => {
    if (draining) return;
    draining = true;
    ++generation;
    cleanup?.(); cleanup = undefined;
    try {
      await authView.cancel();
      await client.auth.stopAutoRefresh();
      await runningSync;
      // getSession waits for the Auth SDK's current refresh or sign-in operation.
      const { data } = await client.auth.getSession();
      if (data.session) {
        activeUser = data.session.user.id;
        await sync('sync');
      } else if (host) {
        await native('mailSession', { userId: null, accessToken: null });
      }
    } finally {
      if (host) void native('backgroundDone').catch(() => {});
    }
  };
  window.nimbraSetBackground = (background) => {
    if (background) {
      window.nimbraBackground = true;
      void finishBackground();
    }
  };
  byId('restore').onclick = () => sync('sync');
  byId('use-profile').onclick = event => {
    if (event.isTrusted && !window.nimbraBackground && !byId('preference-conflict').hidden) void sync('restorePreferences');
  };
  byId('enroll').onclick = async () => {
    const picker = byId('enrollment');
    try {
      const accounts = await native('listAccounts');
      picker.replaceChildren();
      picker.hidden = false;
      if (!accounts.length) { picker.textContent = 'Add a mailbox to Nimbra first.'; return; }
      const consent = document.createElement('p');
      consent.textContent = 'Selected accounts will be available to every device signed in to your profile. This includes the access needed to open their mail.';
      picker.append(consent);
      const fields = accounts.map(({ id, email }) => {
        const label = document.createElement('label');
        label.style.display = 'block';
        const checkbox = document.createElement('input');
        checkbox.type = 'checkbox';
        label.append(checkbox, ' ', email);
        picker.append(label);
        const password = document.createElement('input');
        password.type = 'password';
        password.autocomplete = 'off';
        password.setAttribute('aria-label', 'App password for ' + email);
        password.placeholder = 'App password';
        password.hidden = true;
        checkbox.onchange = () => { password.hidden = !checkbox.checked; if (!checkbox.checked) password.value = ''; };
        picker.append(password);
        return { checkbox, id, password };
      });
      const confirm = document.createElement('button');
      confirm.textContent = 'Sync selected accounts';
      confirm.onclick = async () => {
        const selected = fields.filter(({ checkbox }) => checkbox.checked);
        if (!selected.length) return;
        if (selected.some(({ password }) => !password.value)) { status('Enter the app password for each selected mailbox.'); return; }
        const entries = selected.map(({ id, password }) => ({ id, password: password.value }));
        for (const { password } of fields) password.value = '';
        picker.hidden = true;
        await sync('enroll', entries);
      };
      picker.append(confirm);
    } catch (error) { status(error.message); }
  };
  byId('manage').onclick = async () => {
    const run = generation;
    const picker = byId('enrollment');
    const { data, error } = await client.rpc('device_sync_snapshot');
    if (run !== generation) return;
    if (error || data?.user_id !== activeUser) { status('Could not load synced mailboxes.'); return; }
    picker.replaceChildren();
    picker.hidden = false;
    const accounts = data.mailboxes.filter(row => row.config);
    if (!accounts.length) { picker.textContent = 'No password-based mailboxes are synced.'; return; }
    const note = document.createElement('p');
    note.textContent = 'Stopping sync removes the stored app password from your profile. Mailboxes already restored on a device stay connected.';
    picker.append(note);
    for (const mailbox of accounts) {
      const row = document.createElement('p');
      const remove = document.createElement('button');
      remove.textContent = 'Stop syncing';
      row.append(mailbox.config.email + ' ', remove);
      picker.append(row);
      remove.onclick = async () => {
        if (run !== generation || remove.disabled) return;
        remove.disabled = true;
        const result = await client.rpc('device_sync_remove_mailbox', {
          p_id: mailbox.sync_id, p_expected: mailbox.revision, p_operation: requestId(),
        });
        if (run !== generation) return;
        if (result.error || !result.data?.applied) {
          status('The mailbox could not be removed at this revision. Reload the synced mailbox list.');
          remove.disabled = false;
        } else {
          row.remove();
          status('Mailbox removed from your sync profile.');
          await sync('sync');
        }
      };
    }
  };
  byId('logout').onclick = async () => {
    if (runningSync) { status('Wait for the current sync to finish.'); return; }
    await authView.cancel();
    const { error } = await client.auth.signOut({ scope: 'local' });
    if (error) status(error.message);
  };
  const flow = host ? installProviderReturn({
    client, native, storage, report: status,
    connected: async (resource, result, user) => {
      const run = generation;
      if (runningSync) await runningSync;
      const { data } = await client.auth.getSession();
      if (run !== generation || activeUser !== user || data.session?.user.id !== user) return;
      await display(data.session, true);
      if (activeUser === user) status('Connected to ' + (resource === 'mail' ? result.mailbox.email : result.account.label) + '.');
    },
  }) : null;
  window.nimbraProviderFlow = flow;
  const display = async (session, reload = false) => {
    if (window.nimbraBackground) {
      void finishBackground();
      return;
    }
    const user = session?.user?.id ?? null;
    if (activeUser === user && !reload) return;
    activeUser = user;
    showPreferenceConflicts();
    document.body.dataset.page = user ? 'workspace' : 'auth';
    if (user) await authView.cancel();
    chooseMailProvider = undefined;
    const run = ++generation;
    cleanup?.(); cleanup = undefined;
    byId('oauth-mail').replaceChildren(); byId('calendar').replaceChildren(); byId('enrollment').replaceChildren(); byId('enrollment').hidden = true;
    byId('workspace').hidden = !user; byId('auth').hidden = Boolean(user);
    byId('devices').hidden = !host;
    byId('identity').textContent = session?.user.email ?? '';
    status('');
    if (flow) await flow.restore(user);
    if (run !== generation) return;
    if (!user) {
      if (host) await native('mailSession', { userId: null, accessToken: null }).catch(() => {});
      return;
    }
    if (host) void sync('sync');
    chooseMailProvider = mountMail(byId('oauth-mail'), client, user, () => host ? sync('sync') : undefined, () => run === generation);
    void consumeProviderIntent();
    const calendarRoot = document.createElement('div');
    byId('calendar').append(calendarRoot);
    try {
      const dispose = await mountCalendar(calendarRoot, client);
      if (run === generation) {
        cleanup = dispose;
        if (window.ipc && !window.NimbraAndroid) {
          const assistant = createAssistantCalendar(native, user);
          const disposeAssistant = assistant(calendarRoot, dispose);
          cleanup = () => { disposeAssistant(); dispose(); };
        }
      } else dispose();
    } catch (error) { if (run === generation) calendarRoot.textContent = error.message; }
  };
  client.auth.onAuthStateChange((event, session) => {
    setTimeout(() => {
      if (event === 'TOKEN_REFRESHED' && !window.nimbraBackground && host && activeUser === session?.user?.id) void sync('sync');
      else void display(session);
    }, 0);
  });
  const refresh = () => {
    if (!window.nimbraBackground && activeUser && host && document.visibilityState === 'visible') void sync('sync');
  };
  document.addEventListener('visibilitychange', refresh);
  if (!window.nimbraBackground && host) window.setInterval(refresh, 120_000);
}
start().catch(error => {
  document.body.dataset.page = 'workspace';
  status(error.message);
});

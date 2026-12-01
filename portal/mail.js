import { button, element, status, tell } from './calendar/ui.js';
import { connectionAvailability, mountAuthorization } from './provider.js';

export function mountMail(root, client, user, reconcile, alive) {
  const message = status();
  const actions = element('div', { class: 'actions' });
  const accounts = element('div');
  const refresh = button('Refresh mailboxes', () => { tell(message, ''); void reload(); });
  root.replaceChildren(element('h2', {}, 'Link a mailbox'), actions, accounts, refresh, message);
  const choices = new Map();
  let generation = 0;
  let loading = false;
  let pendingProvider;

  async function api(action, fields = {}) {
    const { data, error } = await client.functions.invoke('mail-api', { body: { action, ...fields } });
    if (!error) return data;
    const body = await error.context?.json?.().catch(() => undefined);
    throw new Error(body?.error?.message || 'The mailbox service is unavailable.');
  }
  async function reload() {
    const run = ++generation;
    loading = true;
    try {
      const data = await api('mailboxes.list');
      if (!alive() || run !== generation) return;
      if (user !== data.user_id) throw new Error('Your signed-in profile changed. Reopen the workspace.');
      for (const [provider, choice] of choices) choice.update(connectionAvailability(data.oauthAvailable, provider));
      accounts.replaceChildren();
      for (const mailbox of data.mailboxes) {
        const remove = button('Unlink', () => {
          const confirm = button('Unlink this mailbox on all devices', async () => {
            confirm.disabled = true;
            try {
              await api('mailboxes.disconnect', { id: mailbox.id });
              if (alive()) await changed();
            } catch (error) {
              if (alive()) tell(message, error.message);
            } finally { confirm.disabled = false; }
          });
          row.replaceChildren(mailbox.email + ' ', confirm, button('Cancel', reload));
        });
        const row = element('p', {}, mailbox.email + ' ', remove);
        accounts.append(row);
      }
    } catch (error) {
      if (!alive() || run !== generation) return;
      for (const choice of choices.values()) choice.update('unknown');
      tell(message, error.message);
    }
    loading = false;
    if (pendingProvider) {
      choices.get(pendingProvider).open();
      pendingProvider = undefined;
    }
  }
  async function changed() {
    await reconcile();
    if (alive()) await reload();
  }
  function providerButton(provider, label) {
    const form = element('div');
    actions.append(form);
    let available = 'loading';
    let open;
    let version = 0;
    const show = () => {
      const current = ++version;
      form.replaceChildren();
      open = mountAuthorization(form, {
        api, provider, label, resource: 'mail', available, connectionStatus: message, alive: () => alive() && current === version,
        restart: show, connected: async ({ mailbox }) => {
          show();
          tell(message, 'Connected to ' + mailbox.email + '.');
          await changed();
        },
      });
    };
    show();
    choices.set(provider, {
      open: () => open(),
      update(state) {
        if (state === available) return;
        available = state;
        show();
      },
    });
  }
  providerButton('google', 'Google');
  providerButton('microsoft', 'Microsoft');
  void reload();
  return provider => {
    if (!alive() || !choices.has(provider)) return;
    if (loading) pendingProvider = provider;
    else choices.get(provider).open();
  };
}

import { createConfirmationWait } from './profile-auth.js';

const el = id => document.getElementById(id);
const waitingText = {
  waiting: 'Nimbra will sign you in as soon as your email is confirmed.',
  checking: 'Checking for confirmation…',
  offline: 'Couldn’t reach Nimbra. We’ll check again when you’re online.',
  rate_limited: 'The service needs a moment. We’ll check again automatically.',
  confirmed: 'Email confirmed. Opening your profile…',
};

export function mountAuth(auth, probe, acceptSession) {
  let mode = 'login';
  let request = 0;
  let resendTimer;
  let busy = false;
  const visible = () => !window.nimbraBackground && !el('auth').hidden && document.visibilityState === 'visible';
  const feedback = message => { el('auth-feedback').textContent = message; };

  function show(next) {
    mode = next;
    const creating = mode === 'register';
    const waiting = mode === 'waiting';
    el('auth-title').textContent = waiting ? 'Check your email' : creating ? 'Create your profile' : 'Welcome back';
    el('confirmation').hidden = !waiting;
    el('auth-entry').hidden = waiting;
    el('auth-intro').textContent = creating
      ? 'Use one profile for your mailboxes, calendars and settings on every device.'
      : 'Sign in to bring your mailboxes, settings and calendars to this device.';
    el('submit-auth').textContent = creating ? 'Create profile' : 'Sign in';
    el('auth-prompt').textContent = creating ? 'Already have a profile?' : 'New to Nimbra?';
    el('auth-mode').textContent = creating ? 'Sign in' : 'Create a profile';
    el('password').autocomplete = creating ? 'new-password' : 'current-password';
    el('password').type = 'password';
    el('show-password').textContent = 'Show';
    el('show-password').setAttribute('aria-pressed', 'false');
    feedback('');
  }

  function enableResendAfter(delay) {
    clearTimeout(resendTimer);
    el('resend-confirmation').disabled = true;
    resendTimer = setTimeout(() => { el('resend-confirmation').disabled = false; }, delay);
  }

  const wait = createConfirmationWait({
    probe, acceptSession, isVisible: visible,
    onState({ state, email }) {
      if (state === 'cancelled') return;
      if (Object.hasOwn(waitingText, state)) {
        if (mode !== 'waiting') {
          show('waiting');
          el('confirmation-address').textContent = email;
          enableResendAfter(60_000);
          el('auth-title').focus();
        }
        el('waiting-status').textContent = waitingText[state];
        el('check-confirmation').disabled = state === 'checking' || state === 'confirmed';
      } else {
        show('login');
        feedback(state === 'expired' ? 'Sign in to continue. You can still use the link in your email.'
          : state === 'invalid_credentials' ? 'Sign in with the password for this email address.'
          : 'We couldn’t verify your sign-in. Please try again.');
        el('password').focus();
      }
    },
  });
  const check = () => { if (mode === 'waiting') void wait.check(); };
  for (const event of ['focus', 'online', 'nimbraProviderReturn']) window.addEventListener(event, check);
  document.addEventListener('visibilitychange', check);
  el('check-confirmation').onclick = check;
  el('resend-confirmation').onclick = async () => {
    const current = request;
    enableResendAfter(60_000);
    try {
      const { error } = await auth.resend({ type: 'signup', email: el('confirmation-address').textContent });
      if (error) throw error;
      if (current === request && mode === 'waiting') feedback('Another confirmation email is on its way.');
    } catch (error) { if (current === request && mode === 'waiting') feedback(error.message); }
  };
  const cancel = () => {
    ++request;
    clearTimeout(resendTimer);
    el('password').value = '';
    el('confirmation-address').textContent = '';
    show('login');
    return wait.cancel();
  };
  window.addEventListener('pagehide', event => { if (!event.persisted) void cancel(); });
  window.addEventListener('pageshow', check);
  el('back-to-login').onclick = async () => {
    await cancel();
    el('email').focus();
    el('email').select();
  };
  el('auth-mode').onclick = () => {
    if (busy) return;
    el('password').value = '';
    show(mode === 'login' ? 'register' : 'login');
    el('email').focus();
  };
  el('show-password').onclick = () => {
    const reveal = el('password').type === 'password';
    el('password').type = reveal ? 'text' : 'password';
    el('show-password').textContent = reveal ? 'Hide' : 'Show';
    el('show-password').setAttribute('aria-pressed', String(reveal));
  };
  el('login').onsubmit = async event => {
    event.preventDefault();
    if (busy || mode === 'waiting' || !visible()) return;
    const current = ++request;
    const credentials = { email: el('email').value.trim(), password: el('password').value };
    const creating = mode === 'register';
    busy = true;
    el('submit-auth').disabled = el('auth-mode').disabled = true;
    feedback('');
    try {
      const { data, error } = creating ? await auth.signUp(credentials) : await auth.signInWithPassword(credentials);
      if (current !== request || window.nimbraBackground) return;
      if (error && error.code !== 'email_not_confirmed') throw error;
      el('password').value = '';
      if (!data.session) wait.start(credentials);
    } catch (error) { if (current === request) feedback(error.message); }
    finally {
      busy = false;
      el('submit-auth').disabled = el('auth-mode').disabled = false;
    }
  };
  return { cancel };
}

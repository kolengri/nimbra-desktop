import assert from 'node:assert/strict';
import test from 'node:test';
import { buildEnvironment } from './desktop-oauth.mjs';

const ambient = { MAIL_GOOGLE_CLIENT_SECRET: 'web-fixture', CALENDAR_MICROSOFT_CLIENT_ID: 'web-app', NIMBRA_BUILTIN_GOOGLE_CLIENT_ID: 'stale', PLATFORM: 'keep' };
test('an unprovisioned package embeds no native or confidential registration', () => {
  assert.deepEqual(buildEnvironment(ambient), { PLATFORM: 'keep' });
});
test('dedicated native registrations can be included independently', () => {
  const google = 'NIMBRA_GOOGLE_CLIENT_ID="google-desktop"\nNIMBRA_GOOGLE_CLIENT_SECRET=public-native-value\n';
  const ms = 'NIMBRA_MICROSOFT_CLIENT_ID=public-ms-native';
  assert.equal(buildEnvironment(ambient, google).NIMBRA_BUILTIN_GOOGLE_CLIENT_SECRET, 'public-native-value');
  assert.equal(buildEnvironment(ambient, ms).NIMBRA_BUILTIN_MICROSOFT_CLIENT_ID, 'public-ms-native');
  assert.deepEqual(buildEnvironment(ambient, google + ms), { PLATFORM: 'keep', NIMBRA_BUILTIN_GOOGLE_CLIENT_ID: 'google-desktop', NIMBRA_BUILTIN_GOOGLE_CLIENT_SECRET: 'public-native-value', NIMBRA_BUILTIN_MICROSOFT_CLIENT_ID: 'public-ms-native' });
});
test('web credentials, partial Google credentials, and executable input fail closed', () => {
  for (const input of ['MAIL_GOOGLE_CLIENT_SECRET=something', 'NIMBRA_GOOGLE_CLIENT_ID=only', 'NIMBRA_MICROSOFT_CLIENT_ID=web-fixture', 'NIMBRA_MICROSOFT_CLIENT_ID=web-app', 'NIMBRA_MICROSOFT_CLIENT_ID=$(touch x)', 'NIMBRA_MICROSOFT_CLIENT_SECRET=confidential']) {
    assert.throws(() => buildEnvironment(ambient, input));
  }
});

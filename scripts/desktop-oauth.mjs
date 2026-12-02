// Bundle only a deliberately selected installed-app registration. Google's Desktop app
// "client secret" is distributed to clients. A Web application secret must stay server-side.
import { readFileSync } from 'node:fs';
import { spawnSync } from 'node:child_process';
import { pathToFileURL } from 'node:url';

const names = ['GOOGLE_CLIENT_ID', 'GOOGLE_CLIENT_SECRET', 'MICROSOFT_CLIENT_ID'];

export function buildEnvironment(source, file) {
  const env = { ...source };
  const serverValues = new Set();
  for (const [key, value] of Object.entries(source)) {
    if (/^(MAIL|CALENDAR)_(GOOGLE|MICROSOFT)_CLIENT_(ID|SECRET)$/i.test(key)) {
      if (value) serverValues.add(value);
      delete env[key];
    }
    if (/^NIMBRA_BUILTIN_/i.test(key)) delete env[key];
  }
  if (file === undefined) return env;
  const seen = new Set();
  for (const raw of file.split(/\r?\n/)) {
    const line = raw.trim();
    if (!line || line.startsWith('#')) continue;
    const match = /^NIMBRA_([A-Z_]+)\s*=\s*(?:"([\w.@-]+)"|'([\w.@-]+)'|([\w.@-]+))$/.exec(line);
    if (!match || !names.includes(match[1]) || seen.has(match[1])) {
      throw new Error('Invalid desktop oauth.env. Use only installed-app registration fields.');
    }
    const [, name, quoted, single, plain] = match;
    const value = quoted ?? single ?? plain;
    if (serverValues.has(value)) throw new Error('Desktop registration matches a configured web registration.');
    env['NIMBRA_BUILTIN_' + name] = value;
    seen.add(name);
  }
  if (!seen.size || seen.has('GOOGLE_CLIENT_ID') !== seen.has('GOOGLE_CLIENT_SECRET')) {
    throw new Error('Provide the Google Desktop app ID and secret together, or a Microsoft public client ID.');
  }
  return env;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const file = process.env.NIMBRA_DESKTOP_OAUTH_ENV;
  const env = buildEnvironment(process.env, file ? readFileSync(file, 'utf8') : undefined);
  const result = spawnSync('cargo', process.argv.slice(2), { env, stdio: 'inherit' });
  if (result.error) throw result.error;
  process.exitCode = result.status ?? 1;
}

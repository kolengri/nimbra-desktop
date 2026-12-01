import { build } from 'esbuild';
import { createHash } from 'node:crypto';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = dirname(fileURLToPath(import.meta.url));
const project = JSON.parse(await readFile(join(root, 'project.json'), 'utf8'));
const override = Boolean(process.env.NIMBRA_SUPABASE_URL || process.env.NIMBRA_SUPABASE_PUBLISHABLE_KEY);
const endpoint = (override ? process.env.NIMBRA_SUPABASE_URL : project.url) || '';
const publicKey = (override ? process.env.NIMBRA_SUPABASE_PUBLISHABLE_KEY : project.publishableKey) || '';
if (Boolean(endpoint) !== Boolean(publicKey)) throw new Error('Provide both Supabase settings.');
if (endpoint && (!/^https:\/\/[a-z\d][a-z\d.-]*$/i.test(endpoint) || new URL(endpoint).origin !== endpoint)) {
  throw new Error('NIMBRA_SUPABASE_URL must be an HTTPS origin.');
}
if (publicKey && !/^sb_publishable_[a-zA-Z0-9_-]+$/.test(publicKey)) {
  throw new Error('Use a Supabase publishable key for the device workspace.');
}

const bundle = await build({
  absWorkingDir: root,
  entryPoints: ['app.js'],
  bundle: true,
  minify: true,
  write: false,
  format: 'iife',
  target: ['es2022'],
  define: {
    NIMBRA_ENDPOINT: JSON.stringify(endpoint),
    NIMBRA_PUBLIC_KEY: JSON.stringify(publicKey),
  },
});
const script = bundle.outputFiles[0].text.replace(/<\/script/gi, '<\\/script');
const hash = createHash('sha256').update(script).digest('base64');
const asset = async name => (await readFile(join(root, '../assets', name))).toString('base64');
const [wordmarkIcon, bodyFont, headingFont] = await Promise.all([
  asset('app-icon.png'), asset('fonts/Geist-Regular.ttf'), asset('fonts/InstrumentSerif-Regular.ttf'),
]);
const html = (await readFile(join(root, 'index.html'), 'utf8'))
  .replace('__APP_ICON__', wordmarkIcon)
  .replace('__GEIST__', bodyFont)
  .replace('__INSTRUMENT__', headingFont)
  .replace('__SCRIPT_HASH__', hash)
  .replace('__CONNECT__', endpoint || "'none'");
const output = html.replace('<!-- APP_SCRIPT -->', () => '<script>' + script + '</script>');
const outputDir = process.env.NIMBRA_PORTAL_OUT_DIR || join(root, 'dist');
await mkdir(outputDir, { recursive: true });
await writeFile(join(outputDir, 'index.html'), output);

if (process.argv.includes('--cargo')) {
  console.log('cargo:rustc-env=NIMBRA_SUPABASE_URL=' + endpoint);
  console.log('cargo:rustc-env=NIMBRA_SUPABASE_PUBLISHABLE_KEY=' + publicKey);
}

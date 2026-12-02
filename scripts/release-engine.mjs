// Bind release inputs to the checked core, including Cargo's effective source and build output.
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { lstatSync, readFileSync, readdirSync, realpathSync } from 'node:fs';
import { dirname, join, relative, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = dirname(dirname(fileURLToPath(import.meta.url)));
const source = 'git+https://github.com/nimbra-mail/core?tag=v0.1.21#ba67f692c82c958074f6075b054f6a9e1f3e79a3';
// SHA-256 of the sorted {path: sha256(bytes)} map from the pinned, patched crate plus LICENSE.
const treeDigest = 'a0a09fad97af6c85f8806e23b7de4ad7bee8f469542ad3cf498892356e76f4ff';
const fixMode = 'Run scripts/local-core.sh off, then verify the pinned Cargo.lock before packaging.';
const prepare = 'Run mail-oauth/prepare-core.sh desktop to prepare the pinned source.';
const sha256 = value => createHash('sha256').update(value).digest('hex');
const options = { cwd: root, encoding: 'utf8', maxBuffer: 128 * 1024 * 1024, stdio: ['ignore', 'pipe', 'inherit'] };
const run = (command, args) => execFileSync(command, args, options);
const cargoConfig = join(root, 'mail-oauth/cargo-config.mjs');

function checkPolicy() {
  if (run(process.execPath, [cargoConfig, root, 'status']).trim() !== 'release') {
    throw new Error('Local engine mode is active. ' + fixMode);
  }
  const packages = readFileSync(join(root, 'Cargo.lock'), 'utf8').split(/^\[\[package\]\]\r?$/m);
  const engine = packages.filter(entry => /^name = "nimbra-core"\r?$/m.test(entry));
  if (engine.length !== 1 || engine[0].match(/^source = "([^"]+)"\r?$/m)?.[1] !== source) {
    throw new Error('Cargo.lock does not identify the release engine. ' + fixMode);
  }
}

function checkedCrate() {
  const patch = run('git', ['hash-object', 'mail-oauth/core.patch']).trim();
  const directory = 'target/mail-oauth/vendor-' + patch;
  run(process.execPath, [cargoConfig, root, 'verify-release', directory, source.split('#')[1]]);
  const crate = join(root, directory, 'nimbra-core');
  const files = Object.create(null);
  function visit(dir) {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const file = join(dir, entry.name);
      const name = relative(crate, file).split(sep).join('/');
      if (entry.isDirectory()) visit(file);
      else if (!entry.isFile()) throw new Error('Unexpected packaged engine entry: ' + name);
      else if (name !== '.cargo-checksum.json') files[name] = sha256(readFileSync(file));
    }
  }
  visit(crate);
  const names = Object.keys(files).sort();
  const canonical = JSON.stringify(Object.fromEntries(names.map(name => [name, files[name]])));
  if (sha256(canonical) !== treeDigest) throw new Error('Prepared engine contents differ from the checked release.');
  const checksum = JSON.parse(readFileSync(join(crate, '.cargo-checksum.json'), 'utf8'));
  if (checksum.package !== null || Object.keys(checksum.files).length !== names.length ||
      names.some(name => checksum.files[name] !== files[name])) {
    throw new Error('Cargo checksums differ from the verified release engine.');
  }
  return realpathSync(join(crate, 'Cargo.toml'));
}

function metadata(manifest, target) {
  const graph = JSON.parse(run('cargo', ['metadata', '--format-version', '1', '--locked', '--filter-platform', target]));
  const engines = graph.packages.filter(pkg => pkg.name === 'nimbra-core');
  if (engines.length !== 1 || engines[0].source !== source || realpathSync(engines[0].manifest_path) !== manifest) {
    throw new Error('Cargo resolved a different engine. Check Cargo path and source overrides. ' + fixMode);
  }
  return graph;
}

function build(manifest, target) {
  const graph = metadata(manifest, target);
  const engine = graph.packages.find(pkg => pkg.name === 'nimbra-core');
  const app = graph.packages.find(pkg => pkg.name === 'nimbra' && realpathSync(pkg.manifest_path) === realpathSync(join(root, 'Cargo.toml')));
  if (!app) throw new Error('Missing desktop package in the locked graph.');
  const args = ['scripts/desktop-oauth.mjs', 'build', '--locked', '--release', '--bin', 'nimbra',
    '--target', target, '--message-format=json-render-diagnostics'];
  const output = run(process.execPath, args);
  const artifacts = output.trimEnd().split('\n').map(line => JSON.parse(line)).filter(m => m.reason === 'compiler-artifact');
  const cores = artifacts.filter(m => m.target.name === 'nimbra_core' && m.target.kind.includes('lib'));
  if (!cores.length || cores.some(m => m.package_id !== engine.id || realpathSync(m.manifest_path) !== manifest)) {
    throw new Error('Cargo built the release with an unexpected engine.');
  }
  const binaries = artifacts.filter(m => m.package_id === app.id && m.target.name === 'nimbra' && m.target.kind.includes('bin'));
  if (binaries.length !== 1 || !lstatSync(binaries[0].executable).isFile()) {
    throw new Error('Cargo did not produce one Nimbra executable.');
  }
  checkPolicy();
  checkedCrate();
  return resolve(binaries[0].executable);
}

try {
  const [action, target] = process.argv.slice(2);
  checkPolicy();
  if (action !== 'policy') {
    const manifest = checkedCrate();
    if (action === 'metadata' || action === 'build') {
      const machine = target || run('rustc', ['-vV']).match(/^host: (\S+)$/m)?.[1];
      if (!machine) throw new Error('Cannot determine the release target.');
      if (action === 'metadata') process.stdout.write(JSON.stringify(metadata(manifest, machine)));
      else console.log(build(manifest, machine));
    } else if (action !== 'verify') throw new Error('Expected policy, verify, metadata or build.');
  }
} catch (error) {
  console.error('Nimbra release engine:', error.message);
  if (error.code === 'ENOENT') console.error(prepare);
  process.exitCode = 1;
}

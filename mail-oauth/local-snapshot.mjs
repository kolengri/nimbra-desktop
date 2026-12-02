// Snapshot the developer's crate into the desktop build directory. Use the checked
// fork version for patch-owned files, accepting either pristine or patched input.
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, lstatSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join, relative } from 'node:path';

const [checkout, revision, patched, manifest, output] = process.argv.slice(2);
const crate = 'crates/nimbra-core/';
const git = (...args) => execFileSync('git', ['-C', checkout, ...args], { encoding: 'utf8' }).trimEnd();
git('merge-base', '--is-ancestor', revision, 'HEAD');
const checked = new Map(readFileSync(manifest, 'utf8').trim().split('\n')
  .map(line => line.split(' ')).filter(([, path]) => path.startsWith(crate))
  .map(([hash, path]) => [path, hash]));
const listed = git('ls-files', '-cz', '--others', '--exclude-standard', '--', crate).split('\0').filter(Boolean);
const files = new Set([...listed, ...checked.keys(), 'LICENSE']);
const digest = createHash('sha256');
for (const path of [...files].sort()) {
  const local = join(checkout, path);
  const target = path === 'LICENSE' ? path : relative(crate, path);
  const hash = checked.get(path);
  const stat = lstatSync(local, { throwIfNoEntry: false });
  if (stat && !stat.isFile()) throw new Error('Unsupported engine entry: ' + path);
  let bytes = stat && readFileSync(local);
  if (hash) {
    const pristine = git('ls-tree', revision, '--', path).match(/blob ([a-f0-9]+)\t/)?.[1];
    const actual = bytes && git('hash-object', '--', path);
    if (actual !== hash && actual !== pristine) throw new Error('Local edits overlap the required mail patch: ' + path);
    bytes = readFileSync(join(patched, target));
  }
  if (!bytes) continue; // An unrelated tracked file deleted by the developer.
  const dest = join(output, 'nimbra-core', target);
  mkdirSync(dirname(dest), { recursive: true });
  writeFileSync(dest, bytes);
  digest.update(target + '\0' + bytes.length + '\0').update(bytes);
}
if (!existsSync(join(output, 'nimbra-core/Cargo.toml'))) throw new Error('Missing local crate manifest');
console.log(digest.digest('hex'));

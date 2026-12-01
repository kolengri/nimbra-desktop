import { createHash } from 'node:crypto';
import { readdir, readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';

const root = process.argv[2];
const files = {};
async function record(directory = '') {
  for (const entry of await readdir(join(root, directory), { withFileTypes: true })) {
    const path = directory ? `${directory}/${entry.name}` : entry.name;
    if (entry.isDirectory()) await record(path);
    else if (entry.isFile()) files[path] = createHash('sha256').update(await readFile(join(root, path))).digest('hex');
    else throw new Error(`Unexpected engine entry ${path}`);
  }
}
await record();
await writeFile(join(root, '.cargo-checksum.json'), JSON.stringify({ files, package: null }));

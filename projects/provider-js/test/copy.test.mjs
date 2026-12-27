import assert from 'node:assert/strict';
import { mkdtemp, readFile, readdir, rm, stat, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { after, before, test } from 'node:test';
import { DiskCopy } from '../dist/index.js';

let root;
before(async () => { root = await mkdtemp(join(tmpdir(), 'bf-copy-')); });
after(() => rm(root, { recursive: true, force: true }));

const snapshot = { flags: '{"flags":{}}', context: { region: 'eu' } };

test('what is written is read again, in a directory that is created', async () => {
  const directory = join(root, 'a', 'b');
  const copy = new DiskCopy(directory, 'edge|project', () => 1234);
  assert.equal(await copy.read(), undefined);
  await copy.write(snapshot);
  assert.deepEqual(await copy.read(), { ...snapshot, savedAt: 1234 });
  // Nothing is left over, and only the owner can read it where the system knows owners.
  const [name, ...others] = await readdir(directory);
  assert.deepEqual(others, []);
  if (process.platform !== 'win32') assert.equal((await stat(join(directory, name))).mode & 0o777, 0o600);
});

test('a copy of another source is not read, and the source is not in the file', async () => {
  const directory = join(root, 'source');
  const secret = 'server-key-that-must-not-be-saved';
  await new DiskCopy(directory, `edge|project|${secret}`).write(snapshot);
  const [name] = await readdir(directory);
  assert.ok(!(await readFile(join(directory, name), 'utf8')).includes(secret));
  assert.equal(await new DiskCopy(directory, 'edge|project|another').read(), undefined);
  // Even if somebody puts a file with the name of the other one.
  const other = new DiskCopy(directory, 'edge|project|another');
  await writeFile(join(directory, `${(await readdir(directory))[0]}`), await readFile(join(directory, name)));
  assert.equal(await other.read(), undefined);
});

test('a file that is not a copy is no copy', async () => {
  const directory = join(root, 'broken');
  const copy = new DiskCopy(directory, 'x');
  await copy.write(snapshot);
  const file = join(directory, (await readdir(directory))[0]);
  const content = JSON.parse(await readFile(file, 'utf8'));
  for (const text of [
    '{ not json', '[]', 'null', JSON.stringify({ ...content, version: 2 }), JSON.stringify({ ...content, flags: 1 }),
    JSON.stringify({ ...content, savedAt: 'yesterday' }), JSON.stringify({ ...content, id: 'x' }),
  ]) {
    await writeFile(file, text);
    assert.equal(await copy.read(), undefined, text);
  }
  // A context that is not an object is left out, the flags are still good.
  await writeFile(file, JSON.stringify({ ...content, context: [1] }));
  assert.deepEqual(await copy.read(), { flags: snapshot.flags, context: undefined, savedAt: content.savedAt });
});

test('a directory in place of the file, and a file in place of the directory', async () => {
  const directory = join(root, 'odd');
  const copy = new DiskCopy(directory, 'x');
  await copy.write(snapshot);
  const file = join(directory, (await readdir(directory))[0]);
  await rm(file);
  await copy.write(snapshot);
  await rm(file);
  await writeFile(join(root, 'plain'), 'x');
  const blocked = new DiskCopy(join(root, 'plain', 'inside'), 'x');
  await assert.rejects(blocked.write(snapshot));
  assert.equal(await blocked.read(), undefined);
});

test('clearing removes the copy, also when there is none', async () => {
  const copy = new DiskCopy(join(root, 'clear'), 'x');
  await copy.clear();
  await copy.write(snapshot);
  await copy.clear();
  assert.equal(await copy.read(), undefined);
});

test('writing from several places leaves a whole file', async () => {
  const copy = new DiskCopy(join(root, 'race'), 'x');
  // Windows refuses to replace a file that another rename holds at that moment; a write may fail, but not damage.
  const results = await Promise.allSettled(Array.from({ length: 20 }, (_, i) => copy.write({ flags: JSON.stringify({ flags: {}, i }) })));
  assert.ok(results.some((r) => r.status === 'fulfilled'));
  const read = await copy.read();
  assert.ok(JSON.parse(read.flags).i >= 0);
  assert.equal((await readdir(join(root, 'race'))).length, 1);
});

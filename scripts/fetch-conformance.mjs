// Downloads the flagd evaluator conformance suite into .conformance/.
import { mkdir, writeFile } from 'node:fs/promises';
import { dirname, join } from 'node:path';

const commit = '77aa1eebb6e6baa7c2499b36e803d84135b896ad';
const base = `https://raw.githubusercontent.com/open-feature/flagd-testbed/${commit}/evaluator`;
const files = [
  'flags/jsonlogic-operators-flags.json',
  'flags/testkit-flags.json',
  ...['disabled', 'errors', 'evaluation', 'evaluator-refs', 'fractional', 'jsonlogic-operators',
    'metadata', 'no-default-variant', 'precision', 'semver', 'string', 'targeting', 'zero-values',
  ].map((name) => `gherkin/${name}.feature`),
];

await Promise.all(files.map(async (file) => {
  const response = await fetch(`${base}/${file}`);
  if (!response.ok) throw new Error(`${file}: HTTP ${response.status}`);
  const target = join('.conformance/evaluator', file);
  await mkdir(dirname(target), { recursive: true });
  await writeFile(target, await response.text());
}));
console.log(`Downloaded ${files.length} files at ${commit.slice(0, 12)}`);

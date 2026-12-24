// Downloads the flagd evaluator conformance suite and the OFREP description into
// .conformance/.
import { mkdir, writeFile } from 'node:fs/promises';
import { dirname, join } from 'node:path';

const ofrep = '98c4e0de5583c0d79dd938b82975c80125335e92';
const commit = '77aa1eebb6e6baa7c2499b36e803d84135b896ad';
const base = `https://raw.githubusercontent.com/open-feature/flagd-testbed/${commit}/evaluator`;
const files = [
  'flags/jsonlogic-operators-flags.json',
  'flags/testkit-flags.json',
  ...['disabled', 'errors', 'evaluation', 'evaluator-refs', 'fractional', 'jsonlogic-operators',
    'metadata', 'no-default-variant', 'precision', 'semver', 'string', 'targeting', 'zero-values',
  ].map((name) => `gherkin/${name}.feature`),
];

const downloads = [
  ...files.map((file) => [`${base}/${file}`, join('.conformance/evaluator', file)]),
  [`https://raw.githubusercontent.com/open-feature/protocol/${ofrep}/service/openapi.yaml`, '.conformance/ofrep.yaml'],
];

// GitHub sometimes answers 5xx or 429 for a moment.
async function download(address, attempts = 5) {
  for (let attempt = 1; ; attempt++) {
    const result = await fetch(address).then(async (response) => {
      if (response.ok) return { text: await response.text() };
      const passing = response.status >= 500 || response.status === 429;
      return { passing, error: new Error(`${address}: HTTP ${response.status}`) };
    }).catch((error) => ({ passing: true, error }));
    if (result.text !== undefined) return result.text;
    if (!result.passing || attempt === attempts) throw result.error;
    await new Promise((resolve) => setTimeout(resolve, 1000 * 2 ** (attempt - 1)));
  }
}

await Promise.all(downloads.map(async ([address, target]) => {
  const text = await download(address);
  await mkdir(dirname(target), { recursive: true });
  await writeFile(target, text);
}));
console.log(`Downloaded ${downloads.length} files, flagd ${commit.slice(0, 12)}, OFREP ${ofrep.slice(0, 12)}`);

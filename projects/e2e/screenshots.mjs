// Takes the pictures for the documentation on the website.
// Needs a fresh environment: npm run up && npm run screenshots
import { createServer } from 'node:http';
import { fileURLToPath } from 'node:url';
import { chromium } from 'playwright-core';
import { Session, adminPassword, edge, evaluate, until } from './lib.mjs';

const out = fileURLToPath(new URL('../website/src/screenshots/', import.meta.url));
const base = 'http://localhost:8080';
const split = (on) => ({ split: [{ variant: 'on', weight: on * 1000 }, { variant: 'off', weight: (100 - on) * 1000 }] });
const employees = { name: 'Employees', match: 'all', conditions: [{ attribute: 'email', operator: 'ends_with', values: ['@example.com'] }], serve: { variant: 'on' } };

const admin = await Session.login('admin', adminPassword);
await admin.call('POST', '/projects', { key: 'shop', name: 'Web shop', description: 'Everything around the online shop' });
for (const flag of [
  { key: 'new-checkout', type: 'boolean', kind: 'experiment', description: 'Shorter checkout form', owner: 'Team shop', tags: ['checkout'], client_visible: true },
  { key: 'search.engine', type: 'string', kind: 'release', description: 'Search with typing mistakes', owner: 'Team search', tags: ['search'], variants: { old: 'v1', new: 'v2' } },
  { key: 'max-upload-mb', type: 'number', kind: 'ops', description: 'Largest file for product pictures', owner: 'Platform', variants: { normal: 10, high: 50 } },
  { key: 'invoice-export', type: 'boolean', kind: 'permission', description: 'Export for business customers', owner: 'Team billing', tags: ['b2b'] },
]) await admin.call('POST', '/projects/shop/flags', flag);
await admin.call('PUT', '/projects/shop/segments/beta-testers?version=0', {
  key: 'beta-testers', name: 'Beta testers', description: 'Customers who see new features first',
  rule: { match: 'all', conditions: [{ attribute: 'plan', operator: 'one_of', values: ['beta', 'preview'] }] },
});
await admin.configure('shop', 'new-checkout', { enabled: true, rules: [employees], fallthrough: split(50) });
await admin.configure('shop', 'search.engine', { enabled: true, rules: [{ conditions: [{ operator: 'in_segment', values: ['beta-testers'] }], serve: { variant: 'new' } }], fallthrough: { variant: 'old' } });
await admin.configure('shop', 'invoice-export', { enabled: true, fallthrough: { variant: 'on' } });
const { key } = await admin.call('POST', '/projects/shop/sdk-keys', { environment: 'development', kind: 'server', name: 'shop backend' });
await admin.call('POST', '/projects/shop/sdk-keys', { environment: 'development', kind: 'client', name: 'shop website' });
const password = 'a-long-test-password';
// The two people of the story on the start page.
for (const [username, display_name, role] of [['adam', 'Adam Kral', 'editor'], ['eva', 'Eva Novak', 'approver']]) {
  await admin.call('POST', '/users', { username, display_name, password });
  const { id } = (await admin.call('GET', '/users')).find((u) => u.username === username);
  await admin.call('POST', '/role-bindings', { user_id: id, role, project: 'shop' });
}
await admin.call('POST', '/role-bindings', { group_name: 'shop-developers', role: 'editor', project: 'shop' });
// Two people and their group from an identity provider, with a token that the picture does not show.
const { id: tokenId, token } = await admin.call('POST', '/tokens', { name: 'identity provider', role: 'admin' });
const scim = async (path, body) => {
  const headers = { Authorization: `Bearer ${token}`, 'Content-Type': 'application/scim+json' };
  const response = await fetch(`${base}/api/v1/scim/v2${path}`, { method: 'POST', headers, body: JSON.stringify(body) });
  if (response.status !== 201) throw new Error(`${path}: ${await response.text()}`);
  return { value: (await response.json()).id };
};
const members = [];
for (const [userName, displayName] of [['jana', 'Jana Horak'], ['tomas', 'Tomas Urban']]) {
  members.push(await scim('/Users', { userName, displayName, externalId: `id-${userName}` }));
}
await scim('/Groups', { displayName: 'shop-developers', members });
await admin.call('DELETE', `/tokens/${tokenId}`);
await admin.call('POST', '/tokens', { name: 'deployment pipeline', role: 'editor', project: 'shop', expires_in_days: 90 });

await admin.call('POST', '/projects/shop/experiments', {
  key: 'shorter-checkout', name: 'Shorter checkout', hypothesis: 'A shorter form increases purchases, because fewer people give up.',
  environment: 'development', flag: 'new-checkout', control_variant: 'off', metrics: [{ event: 'purchase', kind: 'conversion' }],
});
await admin.call('POST', '/projects/shop/experiments/shorter-checkout/start');
await until('experiment on the edge', async () => (await evaluate(edge[0], key, 'new-checkout', { targetingKey: 'x' })).body?.metadata?.experiment);
const metrics = [];
for (let start = 0; start < 2000; start += 100) {
  await Promise.all(Array.from({ length: 100 }, async (_, n) => {
    const targetingKey = `buyer-${start + n}`;
    const { body } = await evaluate(edge[0], key, 'new-checkout', { targetingKey });
    if ((start / 100 + n) % 20 < (body.value ? 5 : 3)) metrics.push({ name: 'purchase', targetingKey });
  }));
}
await fetch(`${edge[0]}/v1/events`, {
  method: 'POST', headers: { Authorization: `Bearer ${key}`, 'Content-Type': 'application/json' }, body: JSON.stringify({ metrics }),
});
await until('results', async () => {
  const r = await admin.call('GET', '/projects/shop/experiments/shorter-checkout/results');
  return r.metrics[0].variants.some((v) => v.verdict === 'better');
}, 60_000);

const browser = await chromium.launch({ channel: 'chrome' });
async function signIn(username, secret) {
  // The website shows all pictures with this size.
  const context = await browser.newContext({ viewport: { width: 1280, height: 800 }, deviceScaleFactor: 1.5, locale: 'en-US', colorScheme: 'light' });
  const page = await context.newPage();
  page.setDefaultTimeout(8000);
  await page.goto(`${base}/login`);
  await page.getByLabel('User name').waitFor();
  if (await page.getByText('Local account').isVisible()) await page.getByText('Local account').click();
  await page.getByLabel('User name').fill(username);
  await page.getByLabel('Password').fill(secret);
  await page.getByRole('button', { name: 'Sign in', exact: true }).click();
  await page.getByRole('heading', { name: 'Projects' }).waitFor();
  return page;
}
const page = await signIn('admin', adminPassword);
const open = async (path, of = page) => {
  await of.goto(`${base}${path}`);
  await of.waitForLoadState('networkidle');
};
const picture = async (name, of = page) => {
  // Without the focus ring and messages of the last action.
  await of.locator('.toasts > div').first().waitFor({ state: 'detached' });
  await of.screenshot({ path: `${out}${name}.png`, animations: 'disabled' });
  console.log(name);
};

await open('/projects/shop/flags');
await picture('flags');
await page.getByRole('button', { name: 'New flag' }).click();
await page.getByRole('textbox', { name: 'Key' }).fill('gift-cards');
await page.getByLabel('Description').fill('Pay with a gift card');
await page.getByLabel('Owner').fill('Team shop');
await picture('new-flag');
await open('/projects/shop/flags/new-checkout?tab=development');
await page.getByRole('button', { name: 'Evaluate' }).click();
await page.getByText('Reason').waitFor();
await picture('flag');
await open('/projects/shop/segments');
await page.getByRole('button', { name: 'Edit' }).click();
await picture('segment');
await open('/projects/shop/connect');
await picture('connect');
await open('/environments');
// The page asks for the state of the edges every ten seconds.
await page.getByText('updating').first().waitFor({ state: 'detached', timeout: 30_000 });
await picture('environments');
await open('/projects/shop/experiments/shorter-checkout');
await page.getByText('Better', { exact: true }).waitFor();
await picture('experiment');

const author = await signIn('adam', password);
await open('/projects/shop/flags/invoice-export?tab=production', author);
await author.getByRole('switch').click();
await author.getByLabel('What does this change do?').fill('Offer the invoice export to all customers');
await picture('proposal', author);
await author.getByRole('button', { name: 'Create change request' }).click();
await author.getByText('Change request created').waitFor();
const reviewer = await signIn('eva', password);
await open('/projects/shop/change-requests', reviewer);
await picture('review', reviewer);
await reviewer.getByRole('button', { name: 'Approve and publish' }).click();
await reviewer.getByText('Nothing is waiting for approval').waitFor();

await open('/access');
await picture('access');
await page.getByText('Managed through SCIM').first().waitFor();
await page.getByRole('heading', { name: 'Users', exact: true }).evaluate((heading) => heading.closest('section').scrollIntoView());
await picture('users');
await open('/projects/shop/audit');
await page.getByRole('button', { name: 'Details' }).first().click();
await picture('audit');

const receiver = createServer((request, response) => request.resume().on('end', () => response.writeHead(204).end()));
await new Promise((resolve) => receiver.listen(0, '0.0.0.0', resolve));
const url = `http://host.docker.internal:${receiver.address().port}/hooks/feature`;
const { id } = await admin.call('POST', '/webhooks', { name: 'Ticket system', url, events: ['flag', 'change_request'], projects: ['shop'] });
await admin.configure('shop', 'max-upload-mb', { enabled: true, fallthrough: { variant: 'normal' } });
await admin.call('POST', `/webhooks/${id}/test`);
await until('the messages', async () => (await admin.call('GET', `/webhooks/${id}/deliveries`)).every((message) => message.delivered));
// The real address is one of this computer.
await page.route('**/api/v1/webhooks', async (route) => {
  const response = await route.fetch();
  await route.fulfill({ response, body: (await response.text()).replace(url, 'https://tickets.example.com/hooks/feature') });
});
await open('/webhooks');
await page.getByRole('button', { name: 'Messages' }).click();
await page.getByText('Delivered').first().waitFor();
await picture('webhooks');
receiver.close();
await browser.close();

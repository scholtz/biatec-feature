// The way of a new team through the hosted service, in Chrome.
import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { chromium } from 'playwright-core';
import { Session, adminPassword, edge, evaluate, unique, until } from '../lib.mjs';

const base = 'http://localhost:8080';
const [ada, ben, eve] = ['ada', 'ben', 'eve'].map(unique);
const key = unique('acme');
const problems = [];
let browser, page;

/** Signs in with the button for GitHub. The page of GitHub itself is replaced. */
async function visit(login, path = '/') {
  const context = await browser.newContext({ viewport: { width: 1360, height: 900 }, locale: 'en-US' });
  await context.route('http://github:8095/**', (route) => {
    const query = new URL(route.request().url()).searchParams;
    const back = `${base}/api/v1/auth/github/callback?state=${query.get('state')}&code=${login}`;
    return route.fulfill({ contentType: 'text/html', body: `<meta http-equiv="refresh" content="0;url=${back}">` });
  });
  const opened = await context.newPage();
  opened.setDefaultTimeout(15_000);
  opened.on('pageerror', (e) => problems.push(e.message));
  opened.on('console', (m) => m.type() === 'error' && !/status of (401|404|409|422)/.test(m.text()) && problems.push(m.text()));
  await opened.goto(base + path);
  await opened.getByRole('link', { name: 'Continue with GitHub' }).click();
  await opened.getByRole('button', { name: 'Sign out' }).waitFor();
  return opened;
}
const picture = async (name, of = page) => {
  if (process.env.SCREENSHOTS) await of.screenshot({ path: `${process.env.SCREENSHOTS}/hosted-${name}.png`, fullPage: true });
};

before(async () => (browser = await chromium.launch({ channel: 'chrome' })));
after(async () => {
  if (process.env.SCREENSHOTS) await page?.screenshot({ path: `${process.env.SCREENSHOTS}/hosted-last.png` });
  await browser?.close();
});

test('a new person creates an organization and a project', async () => {
  page = await visit(ada);
  await page.getByRole('heading', { name: 'Welcome! Create your organization' }).waitFor();
  assert.equal(await page.getByRole('link', { name: 'Environments' }).count(), 0);
  await picture('welcome');
  await page.getByLabel('Name').fill('Acme Shop');
  await page.getByLabel('Key').fill(key);
  await page.getByRole('button', { name: 'Create organization' }).click();
  await page.getByText('No projects yet.').waitFor();
  await page.getByRole('main').getByRole('button', { name: 'New project' }).first().click();
  await page.getByLabel('Name').fill('Web');
  await page.getByText(`${key}.web`).waitFor();
  await page.getByRole('button', { name: 'Create project' }).click();
  await page.waitForURL(`**/projects/${key}.web/flags`);
  // A page of a project also opens directly, although its address has a dot.
  await page.reload();
  await page.getByRole('button', { name: 'Create the first flag' }).waitFor();
});

test('the billing page takes the details of a company', async () => {
  await page.getByRole('link', { name: 'Billing' }).click();
  await page.getByText('Free API requests each month: 10,000').waitFor();
  await page.getByLabel('Company name').fill('Acme s.r.o.');
  await page.getByLabel('Street and number').fill('Hlavna 2');
  await page.getByLabel('City').fill('Kosice');
  await page.getByLabel('Postal code').fill('040 01');
  await page.getByLabel('Company registration number').fill('87654321');
  await page.getByLabel('E-mail for invoices').fill('invoices@acme.example');
  await page.getByRole('checkbox').check();
  await page.getByRole('button', { name: 'Save' }).click();
  await page.getByText(/Terms accepted on/).waitFor();
  // What was saved can be changed.
  await page.reload();
  await page.getByText(/Terms accepted on/).waitFor();
  await page.getByLabel('Street and number').fill('Hlavna 3');
  const saved = page.waitForResponse((r) => r.url().endsWith('/billing/account'));
  await page.getByRole('button', { name: 'Save' }).click();
  assert.equal((await saved).status(), 204);
  await picture('billing');
  await page.goto(`${base}/projects/${key}.web/flags`);
  await page.getByRole('button', { name: 'Create the first flag' }).waitFor();
});

test('an SDK key works at the shared edges', async () => {
  await page.getByRole('button', { name: 'Create the first flag' }).click();
  await page.getByRole('textbox', { name: 'Key' }).fill('banner');
  await page.getByRole('button', { name: 'Create flag', exact: true }).click();
  await page.getByRole('heading', { name: 'banner' }).waitFor();
  await page.getByRole('switch').click();
  await page.getByText('Turned on').first().waitFor();
  await page.getByRole('link', { name: 'Connect' }).click();
  assert.equal(await page.getByRole('tab', { name: 'In-process (flagd)' }).count(), 0);
  await page.getByRole('button', { name: 'New SDK key' }).click();
  await page.getByLabel('Name').fill('shop');
  await page.getByRole('combobox', { name: 'Environment' }).selectOption('development');
  await page.getByRole('button', { name: 'Create key' }).click();
  const secret = await page.getByRole('textbox', { name: 'Secret' }).inputValue();
  await until('flag at the edge', async () => (await evaluate(edge[0], secret, 'banner')).body?.value === true);
  await page.getByRole('dialog').getByRole('button', { name: 'Close' }).click();
});

test('an invitation brings a colleague into the organization, once', async () => {
  await page.getByRole('link', { name: 'Access' }).click();
  assert.equal(await page.getByRole('button', { name: 'New local user' }).count(), 0);
  await page.getByRole('button', { name: 'Invite a person' }).click();
  await page.getByRole('combobox', { name: 'Role' }).selectOption('approver');
  await page.getByRole('button', { name: 'Create invitation link' }).click();
  const link = new URL(await page.getByRole('textbox', { name: 'Secret' }).inputValue());
  assert.equal(link.pathname, '/invitation');
  await picture('invitation');
  await page.getByRole('dialog').getByRole('button', { name: 'Close' }).click();

  const colleague = await visit(ben, link.pathname + link.hash);
  assert.equal(new URL(colleague.url()).hash, '', 'the secret is not in the address');
  await colleague.getByRole('button', { name: 'Accept invitation' }).click();
  await colleague.getByRole('heading', { name: 'Web' }).waitFor();
  await colleague.getByText('Acme Shop').waitFor();
  assert.equal(await colleague.getByRole('link', { name: 'Access' }).count(), 0, 'approvers do not manage access');

  // A new link in the same tab replaces the one before.
  const stranger = await visit(eve, '/invitation#bfi_old');
  await stranger.goto(base + link.pathname + link.hash);
  await stranger.waitForURL(`${base}/invitation`);
  assert.equal(await stranger.evaluate(() => sessionStorage.getItem('biatec-invitation')), link.hash.slice(1));
  const sent = stranger.waitForRequest('**/invitations/accept');
  await stranger.getByRole('button', { name: 'Accept invitation' }).click();
  assert.equal((await sent).postDataJSON().invitation, link.hash.slice(1));
  await stranger.locator('.toasts .error').waitFor();
  await stranger.getByRole('button', { name: 'Not now' }).click();
  await stranger.getByRole('heading', { name: 'Welcome! Create your organization' }).waitFor();
  // The address of a project does not help either.
  await stranger.goto(`${base}/projects/${key}.web/flags`);
  await stranger.locator('.toasts .error').waitFor();
  assert.equal(await stranger.getByText('banner').count(), 0);

  await page.reload();
  await page.getByText(`${ben} (github)`).first().waitFor();
  await picture('access');
});

test('somebody who was removed can still sign out', async () => {
  const again = await visit(ben);
  await again.getByRole('heading', { name: 'Web' }).waitFor();
  await page.getByRole('link', { name: 'Access' }).click();
  page.once('dialog', (dialog) => dialog.accept());
  await page.getByRole('row').filter({ hasText: ben }).getByRole('button', { name: 'Remove' }).click();
  await page.getByText(`${ben} (github)`).first().waitFor({ state: 'detached' });
  await again.getByRole('button', { name: 'Sign out' }).click();
  await again.waitForURL('**/login');
  assert.deepEqual((await again.context().cookies()).filter((c) => c.name === 'biatec_session'), []);
});

test('approvals are a choice of the organization', async () => {
  const isProtected = async () => {
    await page.goto(`${base}/projects/${key}.web/flags/banner`);
    await page.getByRole('tab', { name: 'Production' }).click();
    await page.getByRole('switch').waitFor();
    return page.getByText('protected, needs approval').isVisible();
  };
  assert.equal(await isProtected(), false);
  await page.getByRole('link', { name: 'Organization' }).click();
  await page.getByRole('checkbox').check();
  await page.getByRole('button', { name: 'Save' }).click();
  await page.locator('.toasts').getByText('Saved').waitFor();
  await picture('organization');
  assert.equal(await isProtected(), true);
});

test('somebody in two organizations changes between them', async () => {
  await page.getByRole('link', { name: 'Organization' }).click();
  await page.getByRole('button', { name: 'New organization' }).click();
  const dialog = page.getByRole('dialog');
  await dialog.getByLabel('Name').fill('Second');
  await dialog.getByLabel('Key').fill(unique('second'));
  await dialog.getByRole('button', { name: 'Create organization' }).click();
  await page.getByText('No projects yet.').waitFor();

  // Another tab changes to the first one. This tab keeps working in the second one.
  const other = await page.context().newPage();
  await other.goto(base);
  await other.getByLabel('Current organization').selectOption(key);
  await other.getByRole('heading', { name: 'Web' }).waitFor();
  await other.close();
  await page.getByRole('link', { name: 'Organization' }).click();
  await page.getByLabel('Name').fill('Second, renamed');
  await page.getByRole('button', { name: 'Save' }).click();
  await page.locator('.toasts').getByText('Saved').waitFor();

  await page.goto(base);
  await page.getByRole('heading', { name: 'Web' }).waitFor();
  assert.equal(await page.getByLabel('Current organization').locator('option', { hasText: 'Second, renamed' }).count(), 1);
  assert.equal(await page.getByLabel('Current organization').inputValue(), key);

  // A link to a project opens the organization that owns it.
  await page.getByLabel('Current organization').selectOption({ label: 'Second, renamed' });
  await page.getByText('No projects yet.').waitFor();
  await page.goto(`${base}/projects/${key}.web/flags`);
  await page.getByText('banner').first().waitFor();
  assert.equal(await page.getByLabel('Current organization').inputValue(), key);
});

test('deleting an organization removes its flags from the edges', async () => {
  const operator = await Session.login('admin', adminPassword);
  assert.ok(!(await operator.call('GET', '/projects')).some((p) => p.key.startsWith(key)), 'also the operator does not see it');
  await page.goto(`${base}/projects/${key}.web/connect`);
  await page.getByRole('button', { name: 'New SDK key' }).click();
  await page.getByLabel('Name').fill('last');
  await page.getByRole('combobox', { name: 'Environment' }).selectOption('development');
  await page.getByRole('button', { name: 'Create key' }).click();
  const secret = await page.getByRole('textbox', { name: 'Secret' }).inputValue();
  await until('key at the edge', async () => (await evaluate(edge[0], secret, 'banner')).status === 200);
  await page.getByRole('dialog').getByRole('button', { name: 'Close' }).click();
  await page.getByRole('link', { name: 'Organization' }).click();
  page.once('dialog', (dialog) => dialog.accept('something else'));
  await page.getByRole('button', { name: 'Delete organization' }).click();
  page.once('dialog', (dialog) => dialog.accept(key));
  await page.getByRole('button', { name: 'Delete organization' }).click();
  await page.getByText('No projects yet.').waitFor();
  await until('key is gone', async () => (await evaluate(edge[0], secret, 'banner')).status === 401);
});

test('no page had an error', () => assert.deepEqual(problems, []));

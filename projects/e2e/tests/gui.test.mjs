// Uses the GUI in Chrome like a person. SCREENSHOTS=<directory> keeps pictures.
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { createServer } from 'node:http';
import { after, before, test } from 'node:test';
import { chromium } from 'playwright-core';
import { Session, adminPassword, edge, evaluate, inGroups, unique, until } from '../lib.mjs';

const base = 'http://localhost:8080';
const project = unique('gui');
const reviewer = { username: unique('reviewer'), display_name: 'Rita Reviewer', password: 'a-long-test-password' };
const problems = [];
let browser, page;

async function signIn(username, password) {
  const context = await browser.newContext({ viewport: { width: 1360, height: 900 }, locale: 'en-US' });
  const opened = await context.newPage();
  opened.setDefaultTimeout(8000);
  opened.on('dialog', (dialog) => dialog.accept());
  opened.on('pageerror', (e) => problems.push(e.message));
  // The browser logs expected answers such as 401 before the sign-in, 404 for things that somebody else deleted, 409 for approvals and 422 for mistakes.
  opened.on('console', (m) => m.type() === 'error' && !/status of (401|404|409|422)/.test(m.text()) && problems.push(m.text()));
  // Chrome starts together with the other test files, which takes long on a busy computer.
  const open = new Set();
  opened.on('request', (r) => open.add(r.url()));
  for (const end of ['requestfinished', 'requestfailed']) opened.on(end, (r) => open.delete(r.url()));
  await opened.goto(`${base}/projects/${project}/flags`);
  await opened.getByLabel('User name').waitFor({ timeout: 20_000 }).catch((cause) => {
    throw new Error(`No sign-in form. Requests without an answer: ${[...open].join(', ') || 'none'}`, { cause });
  });
  if (await opened.getByText('Local account').isVisible()) await opened.getByText('Local account').click();
  await opened.getByLabel('User name').fill(username);
  await opened.getByLabel('Password').fill(password);
  await opened.getByRole('button', { name: 'Sign in', exact: true }).click();
  await opened.getByRole('heading', { name: 'Flags', exact: true }).waitFor();
  return opened;
}
const picture = async (name, of = page) => {
  if (process.env.SCREENSHOTS) await of.screenshot({ path: `${process.env.SCREENSHOTS}/${name}.png`, fullPage: true });
};

before(async () => {
  const admin = await Session.login('admin', adminPassword);
  await admin.call('POST', '/projects', { key: project, name: 'Web shop' });
  await admin.call('POST', '/users', reviewer);
  const { id } = (await admin.call('GET', '/users')).find((u) => u.username === reviewer.username);
  await admin.call('POST', '/role-bindings', { user_id: id, role: 'approver', project });
  browser = await chromium.launch({ channel: 'chrome' });
  page = await signIn('admin', adminPassword);
});
after(() => browser?.close());

test('create a flag, target it, try it', async () => {
  await page.getByRole('button', { name: 'Create the first flag' }).click();
  await page.getByRole('textbox', { name: 'Key' }).fill('new-checkout');
  await page.getByLabel('Description').fill('Shorter checkout form');
  await page.getByRole('button', { name: 'Create flag', exact: true }).click();
  await page.getByRole('heading', { name: 'new-checkout' }).waitFor();

  await page.getByRole('button', { name: 'Add rule' }).click();
  await page.getByLabel('Name of rule 1').fill('Employees');
  await page.getByLabel('Attribute').fill('email');
  await page.getByLabel('Operator').selectOption('ends_with');
  await page.getByLabel('Value', { exact: true }).fill('@example.com');
  await page.keyboard.press('Enter');
  await page.getByRole('combobox', { name: 'Variant', exact: true }).first().selectOption('on');
  await page.getByLabel('How to serve').last().selectOption('split');
  await page.getByRole('spinbutton').first().fill('20');
  await page.keyboard.press('Tab');
  assert.equal(await page.getByRole('spinbutton').last().inputValue(), '80');
  await page.getByRole('switch').click();
  await picture('flag');
  await page.getByRole('button', { name: 'Save and publish' }).click();
  await page.getByText('Saved and published').waitFor();
  assert.ok(await page.getByRole('switch').isChecked());

  await page.getByRole('button', { name: 'Evaluate' }).click();
  await page.getByText('TARGETING_MATCH').waitFor();
});

test('a protected environment needs a second person', async () => {
  await page.getByRole('tab', { name: 'Production' }).click();
  await page.getByText('protected, needs approval').waitFor();
  await page.getByRole('switch').click();
  await picture('proposal');
  await page.getByRole('button', { name: 'Create change request' }).click();
  await page.getByText('Change request created').waitFor();
  assert.equal(await page.getByRole('switch').isChecked(), false, 'nothing is published yet');
  await page.getByRole('link', { name: 'Change requests' }).click();
  await page.getByText('Somebody else has to approve this.').waitFor();

  const other = await signIn(reviewer.username, reviewer.password);
  await other.getByRole('link', { name: 'Change requests' }).click();
  await other.getByText('+   "enabled": true').waitFor();
  await picture('review', other);
  await other.getByRole('button', { name: 'Approve and publish' }).click();
  await other.getByText('Nothing is waiting for approval.').waitFor();
  await other.getByRole('link', { name: 'Flags', exact: true }).click();
  assert.ok(await other.getByRole('switch', { name: 'new-checkout in Production' }).isChecked());
  await picture('flags', other);
  assert.equal(await other.getByRole('link', { name: 'Access' }).count(), 0, 'administration is hidden');
});

const tab = (name) => page.getByRole('tab', { name }).click();
const save = async () => {
  await page.getByRole('button', { name: 'Save and publish' }).click();
  await page.getByText('Unsaved changes').waitFor({ state: 'detached' });
};

test('emergency off, JsonLogic and history', async () => {
  await page.goto(`${base}/projects/${project}/flags/new-checkout?tab=production`);
  await page.getByRole('button', { name: 'Emergency off' }).click();
  await page.getByText('Off in Production').waitFor();

  await tab('Staging');
  await page.getByRole('button', { name: 'Write JsonLogic instead' }).click();
  await page.getByLabel('JsonLogic').fill('{ "if": [');
  await page.getByText('This is not valid JSON.').waitFor();
  await page.getByLabel('JsonLogic').fill('{ "if": [ { "==": [ { "var": "plan" }, "beta" ] }, "on", null ] }');
  await save();
  await page.reload();
  assert.match(await page.getByLabel('JsonLogic').inputValue(), /"var": "plan"/);
  await page.getByRole('button', { name: 'Load the state before this' }).first().click();
  await save();
  await page.getByRole('button', { name: 'Write JsonLogic instead' }).waitFor();
});

test('dates in rules, and metadata for applications', async () => {
  await tab('Development');
  await page.getByLabel('Attribute').fill('joined');
  await page.getByLabel('Operator').selectOption('before');
  await page.getByRole('button', { name: /Remove.*@example\.com/ }).click();
  await page.getByLabel('Value', { exact: true }).fill('1.1.2027');
  await page.keyboard.press('Enter');
  await page.getByRole('button', { name: 'Save and publish' }).click();
  await page.getByText("'1.1.2027' is not a time").waitFor();
  await page.getByRole('button', { name: /Remove.*1\.1\.2027/ }).click();
  await page.getByLabel('Value', { exact: true }).fill('2027-01-01');
  await page.keyboard.press('Enter');
  await save();
  await page.getByLabel('Context').fill('{ "joined": "2026-12-24T10:00:00Z" }');
  await page.getByRole('button', { name: 'Evaluate' }).click();
  await page.getByText('TARGETING_MATCH').waitFor();

  await tab('Variants and settings');
  await page.getByLabel('Metadata (JSON)').fill('{ "team": "checkout", "revision": 5 }');
  await page.getByRole('button', { name: 'Save', exact: true }).click();
  await page.getByText("the metadata name 'revision' is reserved").waitFor();
  await page.getByLabel('Metadata (JSON)').fill('{ "team": "checkout" }');
  await page.getByRole('button', { name: 'Save', exact: true }).click();
  const admin = await Session.login('admin', adminPassword);
  await until('metadata', async () =>
    (await admin.call('GET', `/projects/${project}/flags/new-checkout`)).metadata.team === 'checkout');
});

test('experiment from draft to results', async () => {
  await page.goto(`${base}/projects/${project}/experiments`);
  await page.getByRole('button', { name: 'New experiment' }).click();
  // No key can be made of this name, so the form asks for one.
  await page.getByLabel('Name', { exact: true }).fill('短いフォーム');
  assert.ok(await page.getByLabel('Key', { exact: true }).evaluate((input) => input.validity.valueMissing));
  await page.getByLabel('Name', { exact: true }).fill('Košík Łódź');
  assert.equal(await page.getByLabel('Key', { exact: true }).getAttribute('placeholder'), 'kosik-lodz');
  await page.getByLabel('Name', { exact: true }).fill('Shorter form');
  await page.getByLabel('Environment').selectOption('development');
  await page.getByRole('combobox', { name: 'Flag', exact: true }).selectOption('new-checkout');
  await page.getByLabel('Control variant').selectOption('off');
  await page.getByLabel('Event').fill('purchase');
  await page.getByRole('button', { name: 'Create draft' }).click();
  await page.getByRole('heading', { name: 'Shorter form' }).waitFor();
  await page.getByRole('button', { name: 'Start' }).click();
  await page.getByRole('heading', { name: 'purchase' }).waitFor();

  // Real traffic through an edge: everybody with the new form buys something.
  const admin = await Session.login('admin', adminPassword);
  const { key } = await admin.call('POST', `/projects/${project}/sdk-keys`, { environment: 'development', kind: 'server', name: 'traffic' });
  await until('experiment on the edge', async () => (await evaluate(edge[0], key, 'new-checkout', { targetingKey: 'x' })).body?.metadata?.experiment);
  const metrics = [];
  await inGroups(400, async (i) => {
    const targetingKey = `buyer-${i}`;
    const { body } = await evaluate(edge[0], key, 'new-checkout', { targetingKey });
    if (body.value || i % 10 === 0) metrics.push({ name: 'purchase', targetingKey });
  });
  const sent = await fetch(`${edge[0]}/v1/events`, {
    method: 'POST', headers: { Authorization: `Bearer ${key}`, 'Content-Type': 'application/json' }, body: JSON.stringify({ metrics }),
  });
  assert.equal(sent.status, 202);
  await until('result', async () => {
    await page.reload();
    await page.getByRole('heading', { name: 'purchase' }).waitFor();
    return page.getByText('Better', { exact: true }).isVisible();
  }, 20_000);
  await picture('experiment');
  await page.getByRole('button', { name: 'Stop' }).click();
  await page.getByText('The experiment is stopped').waitFor();
});

test('import, archive and delete', async () => {
  await page.goto(`${base}/projects/${project}/flags`);
  await page.getByRole('button', { name: 'Import from flagd' }).click();
  await page.getByLabel('flagd definition').fill(JSON.stringify({
    flags: { imported: { state: 'ENABLED', variants: { a: 'x', b: 'y' }, defaultVariant: 'a', metadata: { links: ['x'], team: 'web' } } },
  }));
  await page.getByLabel('Development').last().check();
  await page.getByRole('button', { name: 'Import', exact: true }).click();
  await page.getByText('imported: links').waitFor();
  const search = page.getByRole('searchbox', { name: 'Search' });
  await search.fill('NO-SUCH-FLAG');
  await page.getByRole('link', { name: 'imported' }).waitFor({ state: 'detached' });
  await search.fill('rélease');
  await page.getByRole('link', { name: 'imported' }).click();
  await tab('Variants and settings');
  await page.getByLabel('Owner').fill('Team shop');
  await page.getByLabel('Tags').fill('shop，cart');
  await page.getByRole('button', { name: 'Save', exact: true }).click();
  await page.getByText('Saved and published').first().waitFor();
  await page.reload();
  await tab('Variants and settings');
  assert.equal(await page.getByLabel('Tags').inputValue(), 'shop, cart');
  // A tag from the API stays whole when another one is added.
  const admin = await Session.login('admin', adminPassword);
  const { version } = await admin.call('GET', `/projects/${project}/flags/imported`);
  await admin.call('PATCH', `/projects/${project}/flags/imported?version=${version}`, { tags: ['寿司、天ぷら'] });
  await page.reload();
  await tab('Variants and settings');
  await page.getByLabel('Tags').fill('寿司、天ぷら, shop');
  await page.getByRole('button', { name: 'Save', exact: true }).click();
  await until('both tags', async () => (await admin.call('GET', `/projects/${project}/flags/imported`)).tags.join('|') === '寿司、天ぷら|shop');
  // The page may still have the previous version.
  await page.reload();
  await tab('Variants and settings');
  await page.getByRole('button', { name: 'Archive' }).click();
  await page.getByRole('button', { name: 'Delete' }).click();
  await page.getByText('Flag deleted').waitFor();
  assert.equal(await page.getByRole('link', { name: 'imported' }).count(), 0);
});

test('users, roles, tokens and edge keys', async () => {
  const secret = async (prefix) => {
    assert.match(await page.getByRole('textbox', { name: 'Secret' }).inputValue(), new RegExp(`^${prefix}_`));
    await page.getByRole('button', { name: 'Close' }).first().click();
  };
  const name = unique('eva');
  await page.goto(`${base}/access`);
  await page.getByRole('button', { name: 'New local user' }).click();
  await page.getByLabel('User name').fill(name);
  await page.getByLabel('Password').fill('a-long-test-password');
  await page.getByRole('button', { name: 'Create user' }).click();
  await page.getByText(name).first().waitFor();

  await page.getByRole('button', { name: 'Assign role' }).first().click();
  await page.getByLabel('Group name').fill(`${name}-group`);
  await page.getByRole('combobox', { name: 'Project', exact: true }).selectOption(project);
  await page.getByRole('button', { name: 'Assign role' }).last().click();
  await page.getByText(`${name}-group`).waitFor();

  await page.getByRole('button', { name: 'New token' }).click();
  await page.getByLabel('Name', { exact: true }).fill(name);
  await page.getByRole('button', { name: 'Create token' }).click();
  await secret('bft');

  await page.getByRole('link', { name: 'Environments' }).click();
  await page.getByRole('button', { name: 'New edge key' }).click();
  await page.getByLabel('Name', { exact: true }).fill(name);
  await page.getByRole('combobox', { name: 'Environment', exact: true }).selectOption('staging');
  await page.getByRole('button', { name: 'Create key' }).click();
  await secret('bfe');
});

test('a role of the organization: defined, given, changed and deleted', { timeout: 90_000 }, async () => {
  const role = unique('team');
  const other = unique('o');
  const member = { username: unique('member'), password: 'a-long-test-password' };
  const admin = await Session.login('admin', adminPassword);
  await admin.call('POST', '/users', member);
  await page.goto(`${base}/access`);
  await page.getByRole('button', { name: 'New role' }).click();
  const form = page.getByRole('dialog', { name: 'New role' });
  await form.getByRole('textbox').first().fill(role);
  assert.ok(await page.getByRole('button', { name: 'Save role' }).isDisabled(), 'a role needs a permission');
  await page.getByLabel('Change flags').check();
  await page.getByRole('button', { name: 'Save role' }).click();
  await page.getByText('Role saved').waitFor();
  await page.getByRole('cell', { name: role }).waitFor();

  // The name of an existing role does not replace it, also one that the page has not loaded.
  await admin.call('PUT', `/custom-roles/${other}`, { permissions: ['audit_read'] });
  await page.getByRole('button', { name: 'New role' }).click();
  await form.getByRole('textbox').first().fill(other);
  await page.getByLabel('Change flags').check();
  await page.getByRole('button', { name: 'Save role' }).click();
  await page.getByText(/already exists/i).waitFor();
  await form.getByRole('button', { name: 'Close' }).click();
  const kept = (await admin.call('GET', '/custom-roles')).find((r) => r.name === other);
  assert.deepEqual(kept.permissions, ['audit_read']);
  await admin.call('DELETE', `/custom-roles/${other}`);

  await page.getByRole('button', { name: 'Assign role' }).first().click();
  await page.getByRole('radio', { name: 'User' }).check();
  await page.getByRole('combobox', { name: 'User', exact: true }).selectOption({ label: `${member.username} (local)` });
  await page.getByRole('combobox', { name: 'Role', exact: true }).selectOption(`c:${role}`);
  await page.getByRole('combobox', { name: 'Project', exact: true }).selectOption(project);
  await page.getByRole('button', { name: 'Assign role' }).last().click();
  const assigned = page.getByRole('row').filter({ hasText: member.username }).filter({ hasText: role });
  await assigned.waitFor();

  const theirs = await signIn(member.username, member.password);
  await theirs.getByRole('button', { name: 'New flag' }).waitFor();

  // A change applies to everybody who has the role.
  const defined = page.getByRole('row').filter({ hasText: role }).filter({ has: page.getByRole('button', { name: 'Change role' }) });
  await defined.getByRole('button', { name: 'Change role' }).click();
  // Somebody else is quicker: the dialog shows their change, and saving works then.
  await admin.call('PUT', `/custom-roles/${role}`, { description: 'By another', permissions: ['flags_write'] });
  await page.getByRole('button', { name: 'Save role' }).click();
  await page.getByText(/changed or deleted this role/i).waitFor();
  await until('their change', async () => (await page.getByRole('dialog').getByRole('textbox').last().inputValue()) === 'By another');
  await page.getByLabel('Read the audit log').check();
  await page.getByLabel('Change flags').uncheck();
  await page.getByRole('button', { name: 'Save role' }).click();
  await defined.getByText('Read the audit log').waitFor();
  await theirs.reload();
  await theirs.getByRole('heading', { name: 'Flags', exact: true }).waitFor();
  assert.equal(await theirs.getByRole('button', { name: 'New flag' }).count(), 0);
  const me = await (await theirs.request.get(`${base}/api/v1/auth/me`)).json();
  assert.deepEqual(me.grants.map((g) => g.permissions), [['audit_read']]);
  await theirs.context().close();

  await defined.getByRole('button', { name: 'Remove' }).click();
  await page.getByText(/this role is still given/i).first().waitFor();
  await assigned.getByRole('button', { name: 'Remove' }).click();
  await assigned.waitFor({ state: 'detached' });
  await defined.getByRole('button', { name: 'Remove' }).click();
  await defined.waitFor({ state: 'detached' });
});

test('somebody with a role of the organization defines and changes only roles within their own permissions', { timeout: 60_000 }, async () => {
  const [managers, larger] = [unique('mgr'), unique('big')];
  // Who sees the roles may manage the organization, and here its members too.
  const own = ['members_manage', 'organization_manage'];
  const member = { username: unique('member'), password: 'a-long-test-password' };
  const admin = await Session.login('admin', adminPassword);
  await admin.call('PUT', `/custom-roles/${managers}`, { permissions: own });
  await admin.call('PUT', `/custom-roles/${larger}`, { permissions: [...own, 'audit_read'] });
  await admin.call('POST', '/users', member);
  const { id } = (await admin.call('GET', '/users')).find((u) => u.username === member.username);
  const binding = await admin.call('POST', '/role-bindings', { user_id: id, custom_role: managers });

  // Approving goes with proposing: the one is not chosen without the other.
  await page.goto(`${base}/access`);
  await page.getByRole('button', { name: 'New role' }).click();
  const all = page.getByRole('dialog', { name: 'New role' });
  await all.getByLabel('Approve changes').check();
  await until('the other permission', () => all.getByLabel('Change flags').isChecked());
  await all.getByRole('button', { name: 'Close' }).click();

  const theirs = await signIn(member.username, member.password);
  await theirs.goto(`${base}/access`);
  const row = (name) => theirs.getByRole('row').filter({ hasText: name }).filter({ has: theirs.getByRole('button', { name: 'Change role' }) });
  await row(larger).waitFor();
  for (const button of ['Change role', 'Remove']) {
    assert.ok(await row(larger).getByRole('button', { name: button }).isDisabled(), button);
    assert.ok(await row(managers).getByRole('button', { name: button }).isEnabled(), button);
  }
  await theirs.getByRole('button', { name: 'New role' }).click();
  const offered = theirs.getByRole('dialog', { name: 'New role' }).getByRole('checkbox');
  assert.equal(await offered.count(), own.length);
  for (const label of ['Manage members and roles', 'Manage the organization']) assert.ok(await theirs.getByLabel(label).isVisible(), label);
  await theirs.context().close();

  await admin.call('DELETE', `/role-bindings/${binding.id}`);
  for (const role of [managers, larger]) await admin.call('DELETE', `/custom-roles/${role}`);
});

test('only invitations within one’s own rights can be revoked', { timeout: 60_000 }, async () => {
  const admin = await Session.login('admin', adminPassword);
  const role = unique('team');
  await admin.call('PUT', `/custom-roles/${role}`, { permissions: ['members_manage'] });
  const member = { username: unique('member'), password: 'a-long-test-password' };
  await admin.call('POST', '/users', member);
  const { id } = (await admin.call('GET', '/users')).find((u) => u.username === member.username);
  const binding = await admin.call('POST', '/role-bindings', { user_id: id, custom_role: role });
  const made = [];
  for (const given of ['admin', 'viewer']) made.push((await admin.call('POST', '/invitations', { role: given, project })).id);

  const theirs = await signIn(member.username, member.password);
  await theirs.goto(`${base}/access`);
  const row = (name) => theirs.getByRole('row').filter({ hasText: project }).filter({ has: theirs.getByRole('cell', { name, exact: true }) });
  await row('Viewer').getByRole('button', { name: 'Revoke' }).waitFor();
  await row('Admin').waitFor();
  assert.equal(await row('Admin').getByRole('button', { name: 'Revoke' }).count(), 0);
  // The same for roles that are given: the reviewer's is larger than theirs.
  const given = theirs.getByRole('row').filter({ hasText: reviewer.username }).filter({ hasText: 'Approver' });
  await given.first().waitFor();
  assert.equal(await given.first().getByRole('button', { name: 'Remove' }).count(), 0);
  await theirs.context().close();

  for (const invitation of made) await admin.call('DELETE', `/invitations/${invitation}`);
  await admin.call('DELETE', `/role-bindings/${binding.id}`);
  await admin.call('DELETE', `/custom-roles/${role}`);
});

test('a webhook with a test message', { timeout: 150_000 }, async () => {
  const messages = [];
  let answer = 204;
  const receiver = createServer(async (request, response) => {
    let body = '';
    for await (const part of request) body += part;
    const message = JSON.parse(body);
    const isTest = message.type === 'webhook.test';
    messages.push(message);
    // Slow enough to see the page while the test message is on its way. Other changes that
    // the webhook gets, when it wants all of them, are accepted at once: tests that run at the
    // same time make many, and they would go out one after another.
    setTimeout(() => response.writeHead(isTest ? answer : 204).end(), isTest ? 4000 : 0);
  });
  await new Promise((resolve) => receiver.listen(0, '0.0.0.0', resolve));
  try {
    const name = unique('tickets');
    await page.getByRole('link', { name: 'Webhooks' }).click();
    await page.getByRole('button', { name: 'New webhook' }).click();
    await page.getByLabel('Name', { exact: true }).fill(name);
    await page.getByLabel('Address').fill(`http://host.docker.internal:${receiver.address().port}/secret-path`);
    // The server would take an empty list for all changes.
    await page.getByLabel('Only these changes').check();
    const flags = page.getByRole('checkbox', { name: 'Flags', exact: true });
    assert.ok(await flags.evaluate((input) => input.validity.valueMissing));
    await flags.check();
    await page.getByLabel('Only these projects').check();
    await page.locator(`input[value="${project}"]`).check();
    await picture('new-webhook');
    await page.getByRole('button', { name: 'Create webhook' }).click();
    assert.match(await page.getByRole('textbox', { name: 'Secret' }).inputValue(), /^whsec_/);
    await page.getByRole('button', { name: 'Close' }).first().click();

    const row = page.getByRole('row').filter({ hasText: name }).first();
    await row.getByRole('cell', { name: 'Flags', exact: true }).waitFor();
    assert.equal(await page.getByText('secret-path').count(), 0, 'the path can be a secret');
    await row.getByRole('button', { name: 'Send test' }).click();
    await page.getByText('Attempts: 1').waitFor();
    assert.equal(await page.getByText('Next attempt').count(), 0, 'it is being sent now');
    await page.getByText('Delivered', { exact: true }).waitFor();
    const tests = messages.filter(({ type }) => type === 'webhook.test');
    assert.deepEqual(tests.map(({ type, data }) => [type, data.target]), [['webhook.test', name]]);
    await picture('webhooks');

    await row.getByRole('button', { name: 'Edit' }).click();
    assert.ok(await flags.isChecked());
    // Somebody else changes the projects meanwhile, and that stays.
    const admin = await Session.login('admin', adminPassword);
    const { id } = (await admin.call('GET', '/webhooks')).find((w) => w.name === name);
    await admin.call('PATCH', `/webhooks/${id}`, { projects: [] });
    await page.getByLabel('All changes').check();
    await page.getByRole('button', { name: 'Save', exact: true }).click();
    await row.getByRole('cell', { name: 'All changes' }).waitFor();
    await row.getByRole('cell', { name: 'All projects' }).waitFor();
    // The form showed all changes, and the changes of the tests that run at the same time would
    // queue up before the next test message. Now only messages about webhooks come, and the
    // page is not used to save the webhook again.
    await admin.call('PATCH', `/webhooks/${id}`, { events: ['webhook'] });
    // The receiver does not want any more messages, and the server turns the webhook off.
    answer = 410;
    await row.getByRole('button', { name: 'Send test' }).click();
    // Some changes of other tests may still be in front of it.
    await page.getByText('HTTP 410').waitFor({ timeout: 60_000 });
    await until('the server to turn it off', async () => !(await row.getByRole('switch').isChecked()));
    await row.getByRole('switch').click();
    await until('the switch', () => row.getByRole('switch').isChecked());
    await row.getByRole('switch').click();
    await page.getByText('Webhook turned off').first().waitFor();
    await until('the switch', async () => !(await row.getByRole('switch').isChecked()));
    assert.ok(await row.getByRole('button', { name: 'Send test' }).isDisabled());
    // Somebody else deletes it while its messages are open.
    await admin.call('DELETE', `/webhooks/${id}`);
    await row.waitFor({ state: 'detached' });

    await admin.call('POST', '/webhooks', { name, url: `http://host.docker.internal:${receiver.address().port}/` });
    await page.reload();
    await row.getByRole('button', { name: 'Delete' }).click();
    await row.waitFor({ state: 'detached' });
  } finally {
    receiver.close();
  }
});

test('segments, keys and all other pages', async () => {
  await page.goto(`${base}/projects/${project}/flags`);
  await page.getByRole('link', { name: 'Segments' }).click();
  await page.getByRole('button', { name: 'New segment' }).click();
  await page.getByLabel('Name', { exact: true }).fill('Beta testers');
  await page.getByLabel('Attribute').fill('plan');
  await page.getByLabel('Value', { exact: true }).fill('beta, preview');
  await page.keyboard.press('Tab');
  await picture('segment');
  await page.getByRole('button', { name: 'Save segment' }).click();
  await page.getByText('plan is one of beta, preview').waitFor();
  // During an update, a newer server can send an operator that this GUI does not know.
  await page.route('**/segments', async (route) => {
    const response = await route.fetch();
    await route.fulfill({ response, body: (await response.text()).replace(/"operator":"\w+"/g, '"operator":"new_operator"') });
  });
  await page.reload();
  await page.getByText('new_operator').waitFor();
  await page.unroute('**/segments');

  await page.getByRole('link', { name: 'Connect' }).click();
  await page.getByRole('button', { name: 'New SDK key' }).click();
  await page.getByLabel('Name', { exact: true }).fill('shop backend');
  await page.getByLabel('Environment').selectOption('development');
  await page.getByRole('button', { name: 'Create key' }).click();
  assert.match(await page.getByRole('textbox', { name: 'Secret' }).inputValue(), /^bfs_/);
  await page.getByRole('button', { name: 'Close' }).first().click();

  const pages = { Experiments: 'Experiments', History: 'History', Environments: 'Environments', Access: 'Access', 'Audit log': 'Audit log' };
  for (const [link, heading] of Object.entries(pages)) {
    await page.getByRole('link', { name: link, exact: true }).click();
    await page.getByRole('heading', { name: heading, exact: true }).waitFor();
    await page.waitForLoadState('networkidle');
    await picture(heading.toLowerCase().replace(' ', '-'));
  }
  // Narrow screens must not scroll sideways.
  await page.setViewportSize({ width: 360, height: 800 });
  await page.goto(`${base}/projects/${project}/flags/new-checkout`);
  await page.getByRole('heading', { name: 'new-checkout' }).waitFor();
  await picture('phone');
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), 'page is wider than the screen');
});

test('every language, with errors of the server', async () => {
  const read = (path) => JSON.parse(readFileSync(new URL(`../../${path}.json`, import.meta.url), 'utf8'));
  const context = await browser.newContext({ viewport: { width: 1360, height: 900 }, locale: 'sk-SK' });
  const guest = await context.newPage();
  guest.setDefaultTimeout(8000);
  guest.on('pageerror', (e) => problems.push(e.message));
  await guest.goto(`${base}/login`);
  const slovak = read('admin-ui/src/locales/sk');
  await guest.getByRole('button', { name: slovak['signIn.submit'], exact: true }).waitFor();
  if (await guest.getByText(slovak['signIn.local']).isVisible()) await guest.getByText(slovak['signIn.local']).click();
  await guest.getByLabel(slovak['signIn.userName']).fill(unique('nobody'));
  await guest.getByLabel(slovak['signIn.password']).fill('wrong');
  await guest.getByRole('button', { name: slovak['signIn.submit'], exact: true }).click();
  await guest.getByText(read('control-plane/locales/sk').InvalidCredentials, { exact: false }).waitFor();
  await context.close();

  // A browser that blocks the storage still shows the GUI and can change the language.
  const strict = await browser.newContext({ locale: 'en-US' });
  await strict.addInitScript(() => Object.defineProperty(window, 'localStorage', { get() { throw new DOMException('blocked', 'SecurityError'); } }));
  const blocked = await strict.newPage();
  blocked.setDefaultTimeout(8000);
  blocked.on('pageerror', (e) => problems.push(e.message));
  await blocked.goto(`${base}/login`);
  await blocked.getByLabel('Language').selectOption('sk');
  await blocked.getByRole('button', { name: slovak['signIn.submit'], exact: true }).waitFor();
  // The last choice wins over a slower one, and a file that is missing changes nothing.
  await blocked.route(/\/assets\/ja-.*\.js/, (route) => setTimeout(() => route.continue(), 700));
  await blocked.route(/\/assets\/de-.*\.js/, (route) => route.abort());
  const select = blocked.locator('select[aria-label]').first();
  const late = blocked.waitForResponse(/\/assets\/ja-/);
  await select.selectOption('ja');
  await select.selectOption('en');
  await late;
  await blocked.waitForTimeout(200);
  assert.equal(await blocked.evaluate(() => document.documentElement.lang), 'en');
  await select.selectOption('de');
  await blocked.getByText('This language cannot be loaded').waitFor();
  assert.equal(await select.inputValue(), 'en');
  await strict.close();

  // The list of the browser is white, also where the select itself is dark.
  const colours = await page.locator('nav > select option').evaluateAll((options) => options.map((o) => getComputedStyle(o).color));
  assert.deepEqual([...new Set(colours)], ['rgb(0, 0, 0)']);

  // The choice of the user stays after a reload, and fits on a phone.
  for (const file of readdirSync(new URL('../../admin-ui/src/locales/', import.meta.url))) {
    const code = file.replace('.json', '');
    await page.evaluate((value) => localStorage.setItem('biatec-language', value), code);
    for (const path of ['flags', 'flags/new-checkout?tab=development']) {
      await page.goto(`${base}/projects/${project}/${path}`);
      await page.getByRole('switch').first().waitFor();
      assert.equal(await page.evaluate(() => document.documentElement.lang), code);
      assert.equal(await page.evaluate(() => document.documentElement.dir), code === 'ar' ? 'rtl' : 'ltr');
      assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `${code} ${path} is wider than the screen`);
    }
    await picture(`phone-${code}`);
  }
  await page.evaluate(() => localStorage.removeItem('biatec-language'));
});

test('the operator oversees the organizations of the installation', async () => {
  // The test before may have left the size of a phone, where the links are behind a menu.
  await page.setViewportSize({ width: 1360, height: 900 });
  await page.goto(`${base}/`);
  await page.getByRole('link', { name: 'Oversight', exact: true }).click();
  await page.getByRole('heading', { name: 'Oversight', exact: true }).waitFor();
  await page.getByRole('heading', { name: 'Alerts', exact: true }).waitFor();
  const row = page.getByRole('row').filter({ has: page.getByRole('button', { name: 'Details' }) }).filter({ hasText: 'default' });
  await row.getByRole('button', { name: 'Details' }).click();
  await page.getByRole('heading', { name: 'default', exact: true }).waitFor();
  // The log begins with the newest entries, and the tests that run at the same time add many.
  const details = page.locator('section').filter({ has: page.getByRole('heading', { name: 'default', exact: true }) });
  const assigned = details.getByText('Role assigned').first();
  for (let pages = 0; pages < 20 && !(await assigned.isVisible()); pages += 1) {
    const older = page.waitForResponse((response) => response.url().includes('/audit?before='));
    await details.getByRole('button', { name: 'Load older entries' }).click();
    await older;
  }
  await assigned.waitFor();
  await picture('oversight');
});

test('feedback reaches the operator', async () => {
  const text = unique('the-list-is-slow');
  await page.goto(`${base}/`);
  await page.getByRole('button', { name: 'Feedback', exact: true }).click();
  await page.getByLabel('Your message').fill(text);
  await page.getByRole('button', { name: 'Send', exact: true }).click();
  await page.getByText('Thank you for your feedback').waitFor();
  await page.getByRole('link', { name: 'Oversight', exact: true }).click();
  await page.getByRole('listitem').filter({ hasText: text }).getByRole('button', { name: 'Mark as done' }).click();
  await page.getByRole('listitem').filter({ hasText: text }).getByRole('button', { name: 'Open again' }).waitFor();
});

test('data export to a warehouse', async () => {
  // A run before this one may have left one behind.
  const admin = await Session.login('admin', adminPassword);
  for (const { kind } of await admin.call('GET', '/warehouses')) await admin.call('DELETE', `/warehouses/${kind}`);
  await page.goto(`${base}/export`);
  const warehouse = (name) => page.locator('form').filter({ has: page.getByRole('heading', { name, exact: true }) });
  const clickhouse = warehouse('ClickHouse');
  await clickhouse.getByLabel('Address').fill('http://nowhere.invalid:8123');
  await clickhouse.getByLabel('User name').fill('biatec');
  await clickhouse.getByLabel('Password').fill('test-only-password');
  await clickhouse.getByRole('button', { name: 'Save' }).click();
  await clickhouse.getByRole('button', { name: 'Test connection' }).waitFor();
  // The stored password does not come back, and the test waits while the form differs.
  assert.equal(await clickhouse.getByLabel('Password').inputValue(), '');
  await clickhouse.getByLabel('Database').fill('other');
  assert.ok(await clickhouse.getByRole('button', { name: 'Test connection' }).isDisabled());
  await clickhouse.getByRole('button', { name: 'Save' }).click();
  // Saved, the form is what is stored again.
  await until('the saved form', () => clickhouse.getByRole('button', { name: 'Test connection' }).isEnabled());
  const bigquery = warehouse('Google BigQuery');
  await bigquery.getByLabel('Service account key (JSON file)').fill('{}');
  await bigquery.getByLabel('Dataset').fill('analytics');
  await bigquery.getByRole('button', { name: 'Save' }).click();
  await page.getByText('the field key is not valid').waitFor();
  await picture('export');
  await clickhouse.getByRole('button', { name: 'Stop sending' }).click();
  await clickhouse.getByRole('button', { name: 'Test connection' }).waitFor({ state: 'detached' });
  assert.equal(await clickhouse.getByLabel('User name').inputValue(), '');
});

test('the browser reported no errors', () => assert.deepEqual(problems, []));

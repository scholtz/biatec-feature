// Starts the environment of compose.yaml and prepares directory accounts.
import { execFileSync } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { mkdirSync, rmSync, writeFileSync, chmodSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { Session, adminPassword, api, compose, state, until } from './lib.mjs';

const directory = fileURLToPath(new URL('.tmp/', import.meta.url));
const profile = ['--profile', 'directory'];
const step = (text) => console.log(`${new Date().toISOString().slice(11, 19)} ${text}`);

compose([...profile, '--profile', 'late', '--profile', 'redis', 'down', '-v']);
rmSync(directory, { recursive: true, force: true });
mkdirSync(directory);

// Certificates, so that LDAPS is tested with verification.
const openssl = (...args) =>
  execFileSync('openssl', args, { cwd: directory, env: { ...process.env, MSYS_NO_PATHCONV: '1' }, stdio: 'pipe' });
openssl('req', '-x509', '-newkey', 'rsa:2048', '-nodes', '-days', '2', '-subj', '/CN=Test CA',
  '-addext', 'basicConstraints=critical,CA:TRUE', '-keyout', 'ca-key.pem', '-out', 'ca.pem');
openssl('req', '-newkey', 'rsa:2048', '-nodes', '-subj', '/CN=directory', '-keyout', 'key.pem', '-out', 'server.csr');
writeFileSync(`${directory}/san.cnf`, 'subjectAltName=DNS:directory\nbasicConstraints=CA:FALSE\n');
openssl('x509', '-req', '-in', 'server.csr', '-CA', 'ca.pem', '-CAkey', 'ca-key.pem', '-CAcreateserial',
  '-days', '2', '-extfile', 'san.cnf', '-out', 'cert.pem');
chmodSync(`${directory}/ca.pem`, 0o644);

const env = {
  LDAP_URL: 'ldaps://directory',
  LDAP_CA_FILE: '/certificates/ca.pem',
  LDAP_BIND_DN: 'CN=svc-feature,CN=Users,DC=biatec,DC=test',
  LDAP_BIND_PASSWORD: 'Service-Passw0rd!',
  LDAP_BASE_DN: 'DC=biatec,DC=test',
  OIDC_ISSUER: 'http://identity:8090/default',
  PUBLIC_URL: 'http://127.0.0.1:18081',
  ADMIN_GROUP: 'feature-admins',
  GITHUB_CLIENT_ID: 'biatec-feature',
  SIGN_UP: 'true',
  SIGNING_KEY: randomBytes(32).toString('base64'),
  EDGE_ENVIRONMENT: 'development',
  TERMS_URL: 'https://example.com/terms',
  PRIVACY_URL: 'https://example.com/privacy',
  BILLING_IBAN: 'SK3112000000198742637541',
  BILLING_SELLER_NAME: 'Example Seller s.r.o.',
  BILLING_SELLER_ADDRESS: 'Hlavna 1, 040 01 Kosice',
  BILLING_SELLER_ID: '12345678',
};
const save = () => writeFileSync(state, JSON.stringify({ env }));
save();

step('starting control planes, directory and identity provider');
compose([...profile, 'up', '-d', '--no-build', 'database', 'control-plane-1', 'control-plane-2', 'directory', 'identity', 'github']);

const samba = (...args) => compose([...profile, 'exec', '-T', 'directory', 'samba-tool', ...args]);
const prepareDirectory = async () => {
  await until('directory', () => samba('domain', 'info', '127.0.0.1'), 120_000);
  samba('user', 'create', 'svc-feature', 'Service-Passw0rd!');
  samba('user', 'create', 'alice', 'Alice-Passw0rd!', '--given-name=Alice', '--surname=Novak');
  samba('user', 'create', 'bob', 'Bob-Passw0rd!');
  samba('user', 'create', 'carol', 'Carol-Passw0rd!');
  // alice is an administrator only through a group in a group.
  samba('group', 'add', 'feature-admins');
  samba('group', 'add', 'platform-team');
  samba('group', 'addmembers', 'feature-admins', 'platform-team');
  samba('group', 'addmembers', 'platform-team', 'alice');
  for (const [source, target] of [['ca.pem', 'ca.pem'], ['cert.pem', 'cert.pem'], ['key.pem', 'key.pem']]) {
    compose([...profile, 'cp', `.tmp/${source}`, `directory:/var/lib/samba/private/tls/${target}`]);
  }
  compose([...profile, 'exec', '-T', 'directory', 'sh', '-c',
    'chown root:root /var/lib/samba/private/tls/*.pem; chmod 600 /var/lib/samba/private/tls/key.pem']);
  compose([...profile, 'restart', '-t', '3', 'directory']);
  // samba-tool answers before the LDAPS port is open, so wait for a real sign-in.
  await until('sign-in through the directory', () => Session.login('alice', 'Alice-Passw0rd!', 'ldap'), 60_000);
};
const prepareEdges = async () => {
  for (const base of api) await until(base, async () => (await fetch(`${base}/api/v1/auth/methods`)).ok, 60_000);
  const admin = await Session.login('admin', adminPassword);
  const { key } = await admin.call('POST', '/edge-keys', { environment: 'development', name: 'e2e' });
  env.EDGE_KEY = key;
  // The edges only accept what this control plane signed.
  env.TRUSTED_KEYS = compose(['exec', '-T', 'control-plane-1', '/app', 'public-key']).trim();
  save();
  compose(['up', '-d', '--no-build', '--no-deps', 'edge-1', 'edge-2', 'admin-ui']);
  for (const port of [19101, 19102]) {
    await until('edge', async () => (await fetch(`http://127.0.0.1:${port}/readyz`)).ok);
  }
  step('edges are ready');
};
await Promise.all([prepareDirectory(), prepareEdges()]);
step('environment is ready');

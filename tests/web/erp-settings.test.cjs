const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

const adapter = { id: 'erp', name: 'ERP', version: '1.0.0', package_revision: 'package-1', authorization: 'token',
  endpoints: [{ name: 'draft', operation: 'upsert_invoice', method: 'POST', path: '/api/draft' }] };
const connection = { id: 'c1', revision: 'r1', package: 'erp', origin: 'https://erp.example.com/', company: 'Example', status: 'disabled', credential_saved: true, last_test: null };

const walk = (node) => node && typeof node === 'object' ? [node, ...node.children.flatMap(walk)] : [];

async function harness(overview) {
  const calls = [], confirmations = [];
  const h = (tag, attrs = {}, ...children) => ({
    tag, attrs: attrs || {}, value: attrs?.value ?? '', children: children.flat(Infinity),
    replaceChildren(...nodes) { this.children = nodes.flat(Infinity); },
    get textContent() { return this.children.join(''); }, set textContent(value) { this.children = [value]; },
  });
  const context = vm.createContext({
    h, currentOrg: 'org', inp: (value, attrs) => h('input', { value, ...attrs }),
    sel: (value, options, attrs) => h('select', { value, ...attrs }, options.map(([, label]) => label)),
    field: (label, input, hint) => h('div', {}, label, input, hint), rowItem: (...items) => h('div', {}, ...items),
    fmtTime: (value) => value, confirmBox: (title, text, label, accept) => confirmations.push(accept),
    api: async (method, path, body) => { calls.push({ method, path, body: body && JSON.parse(JSON.stringify(body)) }); return overview; },
  });
  const source = fs.readFileSync('web/app.js', 'utf8');
  vm.runInContext(source.slice(source.indexOf('const ERP_OPERATIONS ='), source.indexOf('function backupSettings()')), context);
  const tree = context.erpSettings();
  await new Promise(setImmediate);
  const nodes = () => walk(tree);
  const text = () => nodes().flatMap((node) => node.children.filter((child) => typeof child === 'string')).join(' ');
  const button = (label) => nodes().find((node) => node.tag === 'button' && node.children.includes(label));
  const input = (label) => nodes().find((node) => node.attrs['aria-label'] === label);
  const click = (label) => button(label).attrs.onclick({ currentTarget: button(label) });
  return { calls, confirmations, nodes, text, button, input, click };
}

test('without an adapter the page leads to the provider plugins', async () => {
  const page = await harness({ connection: null, adapters: [] });
  assert.match(page.text(), /Install an ERP adapter/);
  assert.equal(page.button('Continue'), undefined);
});

test('enabling approves the listed endpoints of the reviewed package', async () => {
  const page = await harness({ connection, adapters: [adapter] });
  assert.match(page.text(), /Create and update drafts · POST https:\/\/erp\.example\.com\/api\/draft/);
  assert.equal(page.button('Test connection'), undefined);
  await page.click('Approve and enable');
  assert.deepEqual(page.calls.at(-1), { method: 'PUT', path: '/api/erp-connection/enabled',
    body: { enabled: true, revision: 'r1', package_revision: 'package-1' } });
});

test('unsaved settings and credentials block the next step', async () => {
  const page = await harness({ connection, adapters: [adapter] });
  page.input('Credential').value = 'key:secret';
  await page.click('Approve and enable');
  assert.match(page.text(), /Save the credential first/);
  page.input('Company').value = 'Other';
  await page.click('Save credential');
  assert.match(page.text(), /Save the changed settings first/);
  assert.equal(page.calls.length, 1);
});

test('another address asks before it replaces the connection', async () => {
  const page = await harness({ connection, adapters: [adapter] });
  page.input('ERP address').value = 'https://new.example.com';
  await page.click('Save settings');
  assert.equal(page.calls.length, 1);
  await page.confirmations[0]();
  assert.deepEqual(page.calls.at(-1).body, { revision: 'r1', package: 'erp', origin: 'https://new.example.com', company: 'Example' });
});

test('test results list unsupported operations apart from failures', async () => {
  const last_test = { tested_at: 'now', outcome: 'credential_rejected', http_status: 401, operations: ['upsert_invoice'], health: null };
  const page = await harness({ connection: { ...connection, status: 'enabled', last_test }, adapters: [adapter] });
  assert.match(page.text(), /rejected the credential.*\(HTTP 401\)/);
  const lists = page.nodes().filter((node) => node.tag === 'p').map((node) => walk(node).flatMap((n) => n.children).filter((child) => typeof child === 'string'));
  assert.deepEqual(lists.find((list) => list.includes('Supported: ')), ['Create and update drafts', 'Supported: ']);
  assert.match(lists.find((list) => list.includes('Not supported: '))[0], /Upload original PDFs/);
  assert.ok(page.button('Test connection'));
});

test('a changed adapter asks for a new approval', async () => {
  const page = await harness({ connection: { ...connection, status: 'approval_required' }, adapters: [adapter] });
  assert.match(page.text(), /The adapter changed/);
  assert.ok(page.button('Approve and enable') && page.button('Disable'));
});

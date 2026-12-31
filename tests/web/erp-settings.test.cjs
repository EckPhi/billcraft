const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const forms = require('./forms.cjs');

const adapter = { id: 'erp', name: 'ERP', version: '1.0.0', package_revision: 'package-1', authorization: 'token',
  endpoints: [{ name: 'draft', operation: 'upsert_invoice', method: 'POST', path: '/api/draft', queryFields: ['site', 'company'] }] };
const connection = { id: 'c1', revision: 'r1', package: 'erp', origin: 'https://erp.example.com/', company: 'Example', status: 'disabled', credential_saved: true, last_test: null };

const walk = (node) => node && typeof node === 'object' ? [node, ...node.children.flatMap(walk)] : [];

async function harness(overview, responses = {}, open = (context) => context.erpSetup('erp', { id: 'plugin-1', name: 'ERP' })) {
  const calls = [], confirmations = [], visited = [];
  const h = (tag, attrs = {}, ...children) => ({
    tag, attrs: attrs || {}, type: attrs?.type, value: attrs?.value ?? '', children: children.flat(Infinity), isConnected: true,
    replaceChildren(...nodes) { this.children = nodes.flat(Infinity); },
    get textContent() { return this.children.join(''); }, set textContent(value) { this.children = [value]; },
  });
  const context = vm.createContext({
    h, currentOrg: 'org', setTimeout: () => 0, S: { state: { organization: 'My Company' }, plugins: [] }, avatar: () => null, location: { origin: 'https://bc.example.com', replace: (hash) => visited.push(hash) }, instancePath: (path) => '/app' + path,
    checkbox: (label, checked, hint) => { const input = h('input', { type: 'checkbox', checked, 'aria-label': label }); return Object.assign(h('label', {}, input, label, hint), { input }); }, inp: (value, attrs) => h('input', { value, ...attrs }),
    sel: (value, options, attrs) => h('select', { value, ...attrs }, options.map(([, label]) => label)),
    field: (label, input, hint) => h('div', {}, label, input, hint), rowItem: (...items) => h('div', {}, ...items),
    fmtTime: (value) => value, confirmBox: (title, text, label, accept) => confirmations.push(accept),
    api: async (method, path, body) => {
      calls.push({ method, path, body: body && JSON.parse(JSON.stringify(body)) });
      const response = responses[path] ?? overview;
      if (response instanceof Error) throw response;
      return { parked: [], ...response };
    },
  });
  const source = fs.readFileSync('web/app.js', 'utf8');
  vm.runInContext(source.slice(source.indexOf('const ERP_OPERATIONS ='), source.indexOf('function backupSettings()')), context);
  vm.runInContext(source.slice(source.indexOf('const displayVersion ='), source.indexOf('async function refreshPlugins(')), context);
  vm.runInContext(source.slice(source.indexOf('const pluginSetupPath ='), source.indexOf('function deletePlugin(')), context);
  vm.runInContext(source.slice(source.indexOf('const missingPlugin ='), source.indexOf('function pluginSetup(')), context);
  vm.runInContext(source.slice(source.indexOf('const SETUP_SECTIONS ='), source.indexOf('const providerState =')), context);
  forms(context);
  const tree = open(context);
  await new Promise(setImmediate);
  const nodes = () => [...walk(tree), ...walk(tree.headActions)];
  const text = () => nodes().flatMap((node) => node.children.filter((child) => typeof child === 'string')).join(' ');
  const button = (label) => nodes().find((node) => node.tag === 'button' && node.children.includes(label));
  const input = (label) => nodes().find((node) => node.attrs['aria-label'] === label);
  const click = (label) => button(label).attrs.onclick({ currentTarget: button(label) });
  return { calls, confirmations, visited, nodes, text, button, input, click };
}

test('the former connection page opens the plugin that is connected', async () => {
  const open = (context) => context.erpSettings();
  assert.deepEqual((await harness({ connection, adapters: [adapter] }, {}, open)).visited, ['#/settings/plugin/erp']);
  assert.deepEqual((await harness({ connection: null, adapters: [adapter] }, {}, open)).visited, ['#/settings/plugins/erp']);
});

test('a plugin that is not installed can only be removed', async () => {
  const gone = await harness({ connection: null, adapters: [] });
  assert.match(gone.text(), /not installed/);
  assert.equal(gone.button('Save'), undefined);
  const page = await harness({ connection: { ...connection, status: 'adapter_missing' }, adapters: [] }, {}, (context) => context.erpSetup('erp'));
  assert.match(page.text(), /The plugin erp is not installed\. Install it again.*Find plugin/);
  assert.equal(page.button('Save'), undefined);
  assert.equal(page.button('Turn on'), undefined);
  assert.ok(page.button('Remove connection'));
});

test('unattended sync can be turned off while the plugin is missing', async () => {
  const missing = { ...connection, status: 'adapter_missing', unattended: true, can_sync_unattended: false };
  const label = 'Send accepted invoices automatically';
  const page = await harness({ connection: missing, adapters: [] }, { '/api/erp-connection/unattended': { connection: { ...missing, unattended: false }, adapters: [] } },
    (context) => context.erpSetup('erp'));
  assert.equal(page.input(label).disabled, false);
  await page.input(label).onchange({ currentTarget: page.input(label) });
  assert.deepEqual(page.calls.at(-1), { method: 'PUT', path: '/api/erp-connection/unattended', body: { revision: 'r1', unattended: false } });
  assert.match(page.text(), /Unattended sync is off/);
  assert.equal(page.input(label), undefined);
});

test('a new connection saves the settings and the key together', async () => {
  const disabled = { connection: { ...connection, credential_saved: false }, adapters: [adapter] };
  const responses = { '/api/erp-connection': { connection: null, adapters: [adapter] }, '/api/erp-connection/credential': { connection, adapters: [adapter] } };
  const page = await harness(disabled, responses);
  await page.click('Turn on');
  assert.match(page.text(), /Save the connection first/);
  page.input('ERP address').value = 'https://erp.example.com';
  page.input('Company').value = 'Example';
  page.input('API key and secret').value = 'key:secret';
  responses['/api/erp-connection'] = disabled;
  await page.click('Save');
  assert.deepEqual(page.calls.slice(1), [
    { method: 'PUT', path: '/api/erp-connection', body: { revision: null, package: 'erp', origin: 'https://erp.example.com', company: 'Example' } },
    { method: 'PUT', path: '/api/erp-connection/credential', body: { revision: 'r1', credential: 'key:secret' } }]);
  assert.equal(page.input('API key and secret').value, '');
});

test('a refused key keeps the input and reports that the settings were saved', async () => {
  const page = await harness({ connection, adapters: [adapter] }, { '/api/erp-connection/credential': new Error('Bad key') });
  page.input('Company').value = 'Other';
  page.input('API key and secret').value = 'wrong';
  await page.click('Save');
  assert.match(page.text(), /settings were saved, but not the API key and secret: Bad key/);
  assert.equal(page.input('API key and secret').value, 'wrong');
});

test('another plugin keeps its connection until a person switches', async () => {
  const other = { ...connection, id: 'c2', revision: 'r2', package: 'other-erp', status: 'enabled' };
  const adapters = [adapter, { ...adapter, id: 'other-erp', name: 'Other ERP' }];
  const fresh = await harness({ connection: other, adapters });
  assert.match(fresh.text(), /Other ERP is on in this organization/);
  assert.match(fresh.text(), /Not set up/);
  assert.equal(fresh.input('ERP address').value, '');
  assert.equal(fresh.button('Remove connection'), undefined);
  fresh.input('ERP address').value = 'https://erp.example.com';
  await fresh.click('Save');
  assert.equal(fresh.confirmations.length, 0);
  assert.equal(fresh.calls.at(-1).body.revision, null);

  const switched = { connection, parked: [{ ...other, status: 'disabled' }], adapters };
  const page = await harness({ connection: other, parked: [connection], adapters }, { '/api/erp-connection/enabled': switched });
  assert.equal(page.input('Company').value, 'Example');
  assert.equal(page.button('Turn off'), undefined);
  assert.equal(page.nodes().some((node) => node.attrs?.href === '#/settings/erp-mappings'), false, 'those pages show the other ERP');
  await page.click('Turn on');
  assert.equal(page.calls.length, 1);
  await page.confirmations[0]();
  assert.deepEqual(page.calls.at(-1), { method: 'PUT', path: '/api/erp-connection/enabled',
    body: { enabled: true, revision: 'r1', package_revision: 'package-1', turns_off: 'c2' } });
  assert.match(page.text(), /ERP is on, and Other ERP is off/);
  assert.match(page.text(), /Other ERP is also set up in this organization, but off/);
});

test('a switch is confirmed while the other connection collects invoices', async () => {
  const other = { ...connection, id: 'c2', package: 'other-erp', unattended: true };
  const page = await harness({ connection: other, parked: [{ ...connection, unattended: true }], adapters: [adapter] });
  assert.match(page.text(), /This applies again once this ERP is on/);
  await page.click('Turn on');
  assert.equal(page.calls.length, 1);
  await page.confirmations[0]();
  assert.equal(page.calls.at(-1).body.turns_off, 'c2');
});

test('an enabled connection folds the request list and an unapproved one shows all of it', async () => {
  const many = { ...adapter, endpoints: Array.from({ length: 6 }, (_, i) => ({ ...adapter.endpoints[0], path: `/api/${i}` })) };
  assert.match((await harness({ connection: { ...connection, status: 'enabled' }, adapters: [many] })).text(), /Show 3 more requests/);
  for (const status of ['disabled', 'approval_required']) {
    assert.doesNotMatch((await harness({ connection: { ...connection, status }, adapters: [many] })).text(), /more requests/, status);
  }
});

test('the unattended switch needs an enabled connection that supports it', async () => {
  const label = 'Send accepted invoices automatically';
  assert.equal((await harness({ connection, adapters: [adapter] })).input(label).disabled, true);
  const page = await harness({ connection: { ...connection, status: 'enabled', can_sync_unattended: true, unattended: false }, adapters: [adapter] });
  const input = page.input(label);
  assert.equal(input.disabled, false);
  await input.onchange({ currentTarget: input });
  assert.deepEqual(page.calls.at(-1), { method: 'PUT', path: '/api/erp-connection/unattended', body: { revision: 'r1', unattended: true } });
});

test('enabling approves the listed endpoints of the reviewed package', async () => {
  const page = await harness({ connection, adapters: [adapter] });
  assert.match(page.text(), /Create and update drafts POST https:\/\/erp\.example\.com\/api\/draft/);
  await page.click('Turn on');
  assert.deepEqual(page.calls.at(-1), { method: 'PUT', path: '/api/erp-connection/enabled',
    body: { enabled: true, revision: 'r1', package_revision: 'package-1', turns_off: null } });
});

test('unsaved settings and credentials block the next step', async () => {
  const page = await harness({ connection, adapters: [adapter] });
  page.input('API key and secret').value = 'key:secret';
  await page.click('Turn on');
  assert.match(page.text(), /Save the connection first/);
  page.input('API key and secret').value = '';
  page.input('Company').value = 'Other';
  await page.click('Turn on');
  assert.match(page.text(), /Save the connection first/);
  assert.equal(page.calls.length, 1);
});

test('another address asks before it replaces the connection', async () => {
  const page = await harness({ connection, adapters: [adapter] });
  page.input('ERP address').value = 'https://new.example.com';
  await page.click('Save');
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
  const company = page.nodes().find((node) => (node['aria-label'] ?? node.attrs?.['aria-label']) === 'Company');
  company.value = 'Other';
  company.oninput();
  assert.doesNotMatch(page.text(), /rejected the credential/, 'the result is for the saved settings');
});

test('a changed adapter asks for a new approval', async () => {
  const page = await harness({ connection: { ...connection, status: 'approval_required' }, adapters: [adapter] });
  assert.match(page.text(), /The plugin changed/);
  assert.ok(page.button('Approve and turn on') && page.button('Turn off'));
});

test('the approval shows which query values the adapter may add', async () => {
  const page = await harness({ connection, adapters: [adapter] });
  assert.match(page.text(), /\/api\/draft · Query values: company, site/);
});

test('a problem reported by the ERP is not shown as a plain success', async () => {
  for (const state of ['ready', 'degraded', 'unavailable']) {
    const last_test = { tested_at: 'now', outcome: 'connected', http_status: null, operations: ['health'], health: { state, provider_version: '15' } };
    const page = await harness({ connection: { ...connection, status: 'enabled', last_test }, adapters: [adapter] });
    assert.equal(/ERP reports a problem/.test(page.text()), state !== 'ready', state);
    assert.equal(page.nodes().some((node) => node.attrs.class === 'notice small'), state !== 'ready', state);
  }
});

test('other actions keep unsaved input', async () => {
  const enabled = { ...connection, status: 'enabled' };
  const page = await harness({ connection: enabled, adapters: [adapter] }, { '/api/erp-connection/enabled': { connection, adapters: [adapter] } });
  const testing = page.click('Test connection');
  page.input('Company').value = 'Other';
  page.input('API key and secret').value = 'key:secret';
  await testing;
  assert.equal(page.input('Company').value, 'Other');
  await page.click('Turn off');
  assert.deepEqual(page.calls.slice(1).map((call) => call.body.revision), ['r1', 'r1']);
  assert.equal(page.button('Turn off'), undefined);
  assert.equal(page.input('Company').value, 'Other');
  assert.equal(page.input('API key and secret').value, 'key:secret');
});

test('saved input is cleared from the form', async () => {
  const page = await harness({ connection, adapters: [adapter] });
  page.input('API key and secret').value = 'key:secret';
  await page.click('Save');
  assert.equal(page.input('API key and secret').value, '');
  page.input('Company').value = 'Other';
  await page.click('Save');
  assert.equal(page.input('Company').value, 'Example');
});

test('every request that a plugin can declare has a name', async () => {
  const source = fs.readFileSync('src/financial/contract.rs', 'utf8');
  const variants = source.match(/pub enum Operation \{([^}]*)\}/)[1].match(/^\s*[A-Z]\w*(?=,)/gm);
  const operations = variants.map((name) => name.trim().replace(/(?!^)[A-Z]/g, '_$&').toLowerCase());
  assert.ok(operations.includes('upsert_credit_note'));
  const endpoints = operations.map((operation) => ({ name: operation, operation, method: 'POST', path: `/api/${operation}`, queryFields: [] }));
  const text = (await harness({ connection, adapters: [{ ...adapter, endpoints }] })).text();
  assert.match(text, /Create and update draft credit notes/);
  // Without a name, a request follows the one before it directly.
  assert.doesNotMatch(text, /\/api\/\S+\s+POST/);
});

test('an administrator turns the open work on, with an address for its links', async () => {
  const live = (overview) => ({ status: { condition: 'connected' }, heard_at: null, uploads: false, overview });
  const at = (overview) => ({ connection: { ...connection, status: 'enabled', live: live(overview) }, adapters: [adapter] });
  const path = '/api/erp-connection/overview', label = 'Show open work in the ERP';
  const page = await harness(at({ enabled: false, address: null, delivery: null }), { [path]: at({ enabled: true, address: 'https://bc.example.com/app', delivery: { condition: 'sent', at: 1, on: true } }) });
  assert.equal(page.input(label).attrs.checked, false);
  assert.equal(page.input('Address for links'), undefined);
  await page.input(label).onchange({ currentTarget: page.input(label) });
  // The address where the administrator uses BillCraft right now.
  assert.deepEqual(page.calls.at(-1), { method: 'PUT', path, body: { revision: 'r1', enabled: true, address: 'https://bc.example.com/app' } });
  assert.match(page.text(), /Last sent/);
  const address = page.input('Address for links');
  address.value = ' ';
  await address.onchange({ currentTarget: address });
  assert.deepEqual(page.calls.at(-1).body, { revision: 'r1', enabled: true, address: '' });

  const old = await harness(at({ enabled: true, address: null, delivery: { condition: 'module_outdated' } }));
  assert.match(old.text(), /Update it there/);
  const stuck = await harness(at({ enabled: false, address: '', delivery: { condition: 'failed', outcome: 'erp_error', http_status: 500 } }), { [path]: at({ enabled: true, address: '', delivery: null }) });
  assert.match(stuck.text(), /may still show earlier entries/);
  await stuck.input(label).onchange({ currentTarget: stuck.input(label) });
  assert.equal(stuck.calls.at(-1).body.address, '', 'links that were turned off stay off');
  const typing = await harness(at({ enabled: true, address: 'https://a.example.com', delivery: null }), { '/api/erp-connection/requests': at({ enabled: true, address: 'https://a.example.com', delivery: null }) });
  typing.input('Address for links').value = 'https://b.example.com';
  await typing.input('Accept PDFs uploaded in the ERP').onchange({ currentTarget: typing.input('Accept PDFs uploaded in the ERP') });
  assert.equal(typing.input('Address for links').value, 'https://b.example.com');
  assert.match(typing.text(), /not saved yet/);
  await typing.input('Address for links').onblur({ currentTarget: typing.input('Address for links') });
  assert.equal(typing.calls.at(-1).body.address, 'https://b.example.com');
  const never = await harness(at({ enabled: false, address: null, delivery: { condition: 'failed', outcome: 'erp_error', http_status: 500 } }));
  assert.doesNotMatch(never.text(), /may still show earlier entries/);
  const none = await harness(at(null));
  assert.equal(none.input(label), undefined, 'an older adapter cannot send it');
});

test('an administrator allows links apart from uploads', async () => {
  const at = (links) => ({ connection: { ...connection, status: 'enabled', live: { status: { condition: 'connected' }, heard_at: null, uploads: true, links, overview: null } }, adapters: [adapter] });
  const path = '/api/erp-connection/requests', label = 'Let people link invoices in the ERP';
  const page = await harness(at(false), { [path]: at(true) });
  assert.equal(page.input(label).attrs.checked, false);
  await page.input(label).onchange({ currentTarget: page.input(label) });
  assert.deepEqual(page.calls.at(-1), { method: 'PUT', path, body: { revision: 'r1', links: true } });
  assert.match(page.text(), /Links from the ERP are on/);
  assert.equal(page.input(label).attrs.checked, true);
});

test('an administrator turns the vendor sync on', async () => {
  const at = (vendors) => ({ connection: { ...connection, status: 'enabled', live: { status: { condition: 'connected' }, heard_at: null, uploads: true, links: false, vendors, overview: null } }, adapters: [adapter] });
  const path = '/api/erp-connection/requests', label = 'Sync vendors with the ERP';
  const page = await harness(at(false), { [path]: at(true) });
  await page.input(label).onchange({ currentTarget: page.input(label) });
  assert.deepEqual(page.calls.at(-1), { method: 'PUT', path, body: { revision: 'r1', vendors: true } });
  assert.match(page.text(), /The vendor sync is on/);
  assert.equal((await harness(at(null))).input(label), undefined, 'an older adapter cannot do it');
});

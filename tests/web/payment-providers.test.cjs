const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const forms = require('./forms.cjs');

const addresses = {
  mistral: { eu: 'https://eu.example/ocr', global: 'https://global.example/ocr' },
  google: { eu: 'https://eu.google.example', us: 'https://us.google.example' },
};
const choice = (id, label, ...options) => ({ id, label, type: 'choice', options, default: '', hint: '' });
const text = (id, label, more = {}) => ({ id, label, type: 'text', options: [], default: '', hint: '', ...more });
const origin = (id, label, more = {}) => text(id, label, { type: 'origin', ...more });
const definition = (id, name, keyVariable, more) => ({ id, name, version: '1.0.0', keyVariable, about: '', recognizesFields: false, ...more });
const plugins = {
  mistral: definition('mistral', 'Mistral OCR 4.1', 'BC_MISTRAL_API_KEY', { recognizesFields: true, key: { type: 'bearer' },
    settings: [choice('region', 'Processing location', ['eu', 'EU endpoint'], ['global', 'Global endpoint'])], address: { setting: 'region', values: addresses.mistral } }),
  azure: definition('azure', 'Azure Document Intelligence', 'BC_AZURE_DOCUMENT_KEY', { key: { type: 'header' },
    settings: [origin('endpoint', 'Azure resource endpoint'), choice('tier', 'Azure pricing tier', ['f0', 'F0'], ['s0', 'S0'])], address: { setting: 'endpoint', values: {} } }),
  google: definition('google', 'Google Document AI', 'BC_GOOGLE_DOCUMENT_CREDENTIALS', { key: { type: 'google-service-account' },
    settings: [choice('region', 'Processing location', ['eu', 'EU'], ['us', 'US']), text('project', 'Google project ID'), text('processor', 'Google OCR processor ID'), text('version', 'Google processor version')],
    address: { setting: 'region', values: addresses.google } }),
  docling: definition('docling', 'Docling', '', { key: { type: 'header', optional: true },
    settings: [origin('endpoint', 'Docling server address', { privateHttp: true, default: 'http://localhost:5001' }), text('version', 'Docling version'), text('preset', 'Docling OCR preset')], address: { setting: 'endpoint', values: {} } }),
  local: definition('local', 'Local OCR', null, { local: true, settings: [] }),
};
async function harness(id, settings, respond = (body) => ({ ...settings, ...body }), secure = true) {
  const calls = [], confirmations = [];
  let focused;
  const h = (tag, attrs = {}, ...children) => ({
    tag, attrs, ...attrs, value: attrs.value ?? '', children: children.flat(Infinity),
    append(...items) { this.children.push(...items.flat(Infinity)); },
    replaceChildren(...items) { this.children = items.flat(Infinity); },
    focus() { focused = this; },
    set textContent(text) { this.children = [text]; },
  });
  settings = { plugins, values: {}, template_fields: [], saved_keys: {}, key_problem: null, key_source: null, ...settings };
  const context = vm.createContext({ ...require('./language.cjs'), ...require('./roles.cjs'), managesPlugin: () => true,
    window: { isSecureContext: secure }, currentOrg: 'org', S: { plugins: [], state: { organization: 'My Company' } }, h, icon: () => '', avatar: () => null, displayVersion: (version) => version, deletePlugin() {}, confirmBox: (title, message, label, action) => confirmations.push(action),
    pluginMissing: (type, id, effect) => [h('p', {}, `${type} ${id} is not installed. ${effect}`)],
    inp: (value, attrs) => h('input', { value, ...attrs }), sel: (value, options, attrs) => h('select', { value, options, ...attrs }),
    rowItem: (...items) => h('div', {}, ...items), field: (...items) => h('div', {}, ...items),
    api: async (method, url, body) => {
      calls.push({ method, url, body: body && JSON.parse(JSON.stringify(body)) });
      if (method === 'GET') return settings;
      if (url.endsWith('template-schema')) return {};
      const response = await respond(body, method);
      if (response instanceof Error) throw response;
      return { ...settings, ...response };
    },
  });
  const source = fs.readFileSync('web/app.js', 'utf8');
  const part = (from, to) => vm.runInContext(source.slice(source.indexOf(from), source.indexOf(to)), context);
  part('const ocrState =', 'function pluginType(');
  part('const SETUP_SECTIONS =', 'const providerState =');
  part('function ocrSetup(', 'function apiCredentialsSettings(');
  forms(context);
  const tree = context.ocrSetup(id, { id });
  await new Promise(setImmediate);
  const walk = (node) => node && typeof node === 'object' ? [node, ...node.children.flatMap(walk)] : [];
  const nodes = () => [...walk(tree), ...walk(tree.headActions)];
  const control = (label) => nodes().find((node) => node['aria-label'] === label);
  const button = (label) => nodes().find((node) => node.tag === 'button' && node.children.includes(label));
  return {
    page: tree, confirmations, context, calls, control, button, get focused() { return focused; },
    text: () => nodes().flatMap((node) => node.children.filter((child) => typeof child === 'string')).join(' '),
    click: async (label) => { const target = button(label); await target.onclick({ currentTarget: target }); },
  };
}

test('turning on Mistral approves the shown address and sends the key once', async () => {
  const app = await harness('mistral', { plugin: 'mistral', values: { region: 'eu' }, key_env: 'BC_MISTRAL_KEY' },
    (body) => ({ enabled: true, key_configured: true, key_source: 'saved', saved_keys: { mistral: { address: body.address, readable: true } }, address: body.address }));
  assert.match(app.text(), /POST https:\/\/eu\.example\/ocr/);
  app.control('Processing location').value = 'global';
  app.control('Processing location').onchange();
  assert.match(app.text(), /POST https:\/\/global\.example\/ocr/);
  app.control('API key').value = ' secret ';
  await app.click('Test connection');
  assert.equal(app.calls[1].url, '/api/payment-ocr/test');
  assert.deepEqual([app.calls[1].body.key, app.calls[1].body.address], ['secret', 'https://global.example/ocr']);
  assert.equal(app.control('API key').value, ' secret ', 'a test keeps the input');
  await app.click('Turn on');
  const { body } = app.calls.at(-1);
  assert.equal(body.enabled, true);
  assert.equal(body.address, 'https://global.example/ocr');
  assert.equal(body.key, 'secret');
  assert.equal(body.key_env, 'BC_MISTRAL_KEY');
  // The page never gets the key back, and the next save does not send it again.
  assert.equal(app.control('API key').value, '');
  assert.match(app.control('API key').placeholder, /Saved/);
  await app.click('Save');
  assert.equal('key' in app.calls.at(-1).body, false);
});

test('the page says what a server needs before it accepts a key', async () => {
  const app = await harness('mistral', { plugin: 'mistral', values: {}, key_env: '', key_problem: 'Protect the server first.' });
  assert.equal(app.control('API key'), undefined);
  assert.match(app.text(), /Protect the server first\./);
  // The environment variable still works.
  await app.click('Turn on');
  assert.equal(app.calls.at(-1).body.key_env, 'BC_MISTRAL_API_KEY');
});

test('a changed address is explained and needs an approval', async () => {
  const app = await harness('mistral', { enabled: true, plugin: 'mistral', values: { region: 'eu' }, address: addresses.mistral.eu, approval_required: true,
    saved_keys: { mistral: { address: 'https://old.example/ocr', readable: true } } });
  assert.match(app.text(), /Needs approval/);
  assert.match(app.text(), /is for https:\/\/old\.example\/ocr/);
  assert.ok(app.button('Approve and save untested'));
  await app.click('Remove API key');
  assert.deepEqual(app.calls.at(-1), { method: 'DELETE', url: '/api/payment-ocr/key/mistral', body: undefined });
});

test('a rejected save keeps what was entered', async () => {
  const app = await harness('azure', { plugin: 'mistral', enabled: true, region: 'eu', key_env: 'BC_MISTRAL_KEY' }, () => new Error('Invalid Azure endpoint'));
  assert.match(app.text(), /This replaces Mistral OCR 4\.1/);
  app.control('Azure resource endpoint').value = 'https://example.com';
  app.control('API key').value = 'secret';
  // After a failed test, a person can go on.
  await app.click('Test connection');
  await app.click('Turn on');
  assert.match(app.text(), /Invalid Azure endpoint/);
  assert.equal(app.control('API key').value, 'secret');
  const { body } = app.calls.at(-1);
  assert.equal(body.plugin, 'azure');
  assert.deepEqual(body.values, { endpoint: 'https://example.com', tier: 'f0' });
  assert.equal(body.key_env, 'BC_AZURE_DOCUMENT_KEY');
  // The person entered this address, so there is nothing to compare.
  assert.equal(body.address, undefined);
});

test('Google takes the content of the service account file', async () => {
  const app = await harness('google', { enabled: true, plugin: 'google', values: { region: 'us', project: 'project', processor: 'abc', version: 'v1' }, key_env: 'BC_GOOGLE_COMPANY_X' });
  app.control('Service account (JSON file)').files = [{ text: async () => '{"type":"service_account"}' }];
  await app.click('Save');
  const { body } = app.calls.at(-1);
  assert.equal(body.key, '{"type":"service_account"}');
  assert.equal(body.address, 'https://us.google.example');
  assert.deepEqual(body.values, { region: 'us', project: 'project', processor: 'abc', version: 'v1' });
  assert.equal(body.key_env, 'BC_GOOGLE_COMPANY_X');
});

test('switching the organization while a file is read sends nothing', async () => {
  const app = await harness('google', { enabled: true, plugin: 'google', values: { region: 'eu' } });
  app.control('Service account (JSON file)').files = [{ text: async () => { app.context.currentOrg = 'other'; return '{}'; } }];
  await app.click('Save');
  assert.equal(app.calls.length, 1);
});

test('settings can be saved without turning the provider on, and HTTP is pointed out', async () => {
  const app = await harness('mistral', { enabled: false, plugin: 'mistral', values: { region: 'eu' } }, undefined, false);
  assert.match(app.text(), /This page uses HTTP/);
  await app.click('Save');
  assert.deepEqual([app.calls.at(-1).body.enabled, app.calls.at(-1).body.draft], [false, true]);
  const on = await harness('mistral', { enabled: true, plugin: 'mistral', values: { region: 'eu' }, revision: 'seen' });
  await on.click('Save');
  assert.deepEqual([on.calls.at(-1).body.enabled, on.calls.at(-1).body.revision], [true, 'seen'], 'the server refuses it if the settings changed meanwhile');
  // It would replace the provider that is on.
  const other = await harness('azure', { enabled: true, plugin: 'mistral', values: { region: 'eu' } });
  assert.doesNotMatch(other.text(), /This page uses HTTP/);
  assert.equal(other.button('Save'), undefined);
});

test('Docling works without a key', async () => {
  const app = await harness('docling', { enabled: true, plugin: 'docling', key_env: '', values: { endpoint: 'http://localhost:5001', version: '2.0' }, monthly_page_limit: 500 });
  app.control('Monthly page limit').value = '0';
  await app.click('Save');
  const { body } = app.calls.at(-1);
  assert.deepEqual([body.values, body.key_env, body.monthly_page_limit, body.address, body.key],
    [{ endpoint: 'http://localhost:5001', version: '2.0', preset: '' }, '', 0, undefined, undefined]);
});

test('the monthly page limit is a whole number or empty', async () => {
  const app = await harness('mistral', { enabled: true, plugin: 'mistral', values: { region: 'eu' }, monthly_page_limit: 500 });
  const limit = app.control('Monthly page limit');
  limit.value = '1.5';
  await app.click('Save');
  // Browsers report an invalid number as an empty value.
  limit.value = '';
  limit.validity = { badInput: true };
  await app.click('Save');
  assert.equal(app.calls.length, 1);
  limit.validity = { badInput: false };
  await app.click('Save');
  assert.equal(app.calls.at(-1).body.monthly_page_limit, null);
});

test('The invoice template supports removing, adding, reordering and restoring factory fields', async () => {
  const org = await harness('mistral', {
    enabled: true, plugin: 'mistral', values: { region: 'eu' },
    template_fields: [
      ['invoice_details.due_date', 'Explicit due date'],
      ['items.quantity', 'Line item quantity'],
      ['totals.subtotal', 'Invoice subtotal'],
    ],
  });
  const { control } = org;
  control('Remove Line items · Quantity').onclick();
  control('Add Line items · Quantity').onclick();
  control('Move Totals section up').onclick();
  await control('Show response schema').onclick();
  assert.equal(org.calls.at(-1).url, '/api/payment-ocr/template-schema');
  assert.deepEqual([org.calls.at(-1).body.plugin, org.calls.at(-1).body.values], ['mistral', { region: 'eu' }]);
  await org.click('Save');
  assert.deepEqual(Array.from(org.calls.at(-1).body.template),
    ['totals.subtotal', 'invoice_details.due_date', 'items.quantity']);
  control('Reset to factory defaults').onclick();
  await org.click('Save');
  assert.equal(org.calls.at(-1).body.template, null);
});

test('The invoice template keeps focus on the moved section or field at either boundary', async () => {
  const org = await harness('mistral', {
    enabled: true, plugin: 'mistral', values: { region: 'eu' },
    template_fields: [
      ['issuer.name', 'Vendor name'],
      ['invoice_details.issue_date', 'Issue date'],
      ['invoice_details.due_date', 'Explicit due date'],
    ],
  });
  const { control } = org;
  for (const name of ['Invoice details section', 'Invoice details · Due date']) {
    const up = `Move ${name} up`;
    const down = `Move ${name} down`;
    control(up).onclick();
    assert.equal(control(up).disabled, true);
    assert.equal(org.focused, control(down));
    control(down).onclick();
    assert.equal(control(down).disabled, true);
    assert.equal(org.focused, control(up));
  }
});

test('a configured plugin that is not installed can only be turned off', async () => {
  const app = await harness('mistral', { plugins: { azure: plugins.azure }, plugin_missing: true, enabled: true, plugin: 'mistral', values: { region: 'eu' } });
  assert.match(app.text(), /ocr mistral is not installed\. The settings stay\. New PDFs wait/);
  assert.equal(app.control('API key'), undefined);
  await app.click('Turn off');
  assert.deepEqual(app.calls.at(-1).body, { enabled: false, plugin: 'mistral' });
  // Another provider can replace it, and the page names it by its ID.
  const other = await harness('azure', { plugins: { azure: plugins.azure }, plugin_missing: true, enabled: true, plugin: 'mistral', values: { region: 'eu' } });
  assert.match(other.text(), /This replaces mistral\./);
});

test('an updated plugin that needs more settings says so', async () => {
  const app = await harness('azure', { enabled: true, plugin: 'azure', values: {}, problem: 'Enter Azure resource endpoint' });
  assert.match(app.text(), /Needs attention/);
  assert.match(app.text(), /Enter Azure resource endpoint\. Until you save valid settings/);
});

test('a plugin that never was part of BillCraft has no environment variable', async () => {
  const app = await harness('custom', { plugin: 'mistral', plugins: { ...plugins, custom: definition('custom', 'Custom OCR', null, {
    key: { type: 'bearer' }, settings: [origin('endpoint', 'Server address')], address: { setting: 'endpoint', values: {} } }) } });
  assert.equal(app.control('Environment variable'), undefined);
  app.control('Server address').value = 'https://ocr.example';
  app.control('API key').value = 'secret';
  await app.click('Test connection');
  await app.click('Turn on');
  const { body } = app.calls.at(-1);
  assert.deepEqual([body.key_env, body.key, body.values], ['', 'secret', { endpoint: 'https://ocr.example' }]);
});

test('after a new installation, the page says that PDFs wait for the key', async () => {
  const open = async (id) => (await harness(id, { enabled: true, plugin: id, key_removed: true })).text();
  assert.match(await open('azure'), /deleted together with the plugin\. PDFs wait until you enter one\./);
  assert.match(await open('docling'), /until you enter one or save without one\./);
});

test('local text recognition needs no key and says what is not installed', async () => {
  const app = await harness('local', { enabled: false, plugin: 'mistral', local_problem: 'Tesseract is not installed, so BillCraft cannot read scans' });
  assert.match(app.text(), /What this plugin needs.*Tesseract is not installed/);
  assert.match(app.text(), /None\. The plugin works inside BillCraft\./);
  assert.equal(app.control('API key'), undefined);
  assert.equal(app.control('Monthly page limit'), undefined);
  await app.click('Turn on');
  const { body } = app.calls.at(-1);
  assert.deepEqual([body.enabled, body.plugin, body.values, body.key_env, body.address], [true, 'local', {}, '', undefined]);
  // Its page does not show the settings of the hosted providers, so it must not save them.
  assert.equal('monthly_page_limit' in body || 'template' in body, false);
});

test('another address needs a new test, also with a key from the server', async () => {
  const app = await harness('mistral', { plugin: 'mistral', enabled: true, key_configured: true, key_source: 'server', values: { region: 'eu' } });
  assert.equal(app.context.bar.connection(), null);
  const before = app.context.bar.tested();
  app.control('Processing location').value = 'global';
  assert.ok(app.context.bar.connection());
  assert.notEqual(app.context.bar.tested(), before);
});

test('turning off keeps the saved key, and an address to approve is marked as untested', async () => {
  const saved = { mistral: { address: 'https://eu.example/ocr', readable: true } };
  const app = await harness('mistral', { plugin: 'mistral', enabled: true, key_configured: true, key_source: 'saved', saved_keys: saved, address: saved.mistral.address, values: { region: 'eu' } });
  app.control('API key').value = 'untested';
  app.control('Processing location').value = 'global';
  await app.click('Turn off');
  assert.equal(app.calls.length, 1, 'unsaved changes need a confirmation');
  await app.confirmations[0]();
  assert.deepEqual(app.calls.at(-1).body, { enabled: false, plugin: 'mistral' });
  const updated = await harness('mistral', { plugin: 'mistral', enabled: true, approval_required: true, key_configured: false, values: { region: 'eu' } });
  assert.ok(updated.button('Approve and save untested'));
});

test('nothing else can be pressed while a change is sent', async () => {
  const during = [];
  let app;
  app = await harness('mistral', { plugin: 'mistral', enabled: true, key_configured: true, key_source: 'server', values: { region: 'eu' } },
    (body) => { during.push(app.page.inert, app.page.headActions.inert); return { ...body }; });
  await app.click('Turn off');
  assert.deepEqual([during, app.page.inert], [[true, true], false]);
});

test('the page is locked while a key file is read, so that turning off cannot be overtaken', async () => {
  const app = await harness('google', { plugin: 'google', enabled: true, approval_required: true, values: { region: 'eu', project: 'p', processor: 'x', version: 'v' } });
  let read;
  app.control('Service account (JSON file)').files = [{ name: 'key.json', size: 1, lastModified: 1, text: () => new Promise((resolve) => { read = resolve; }) }];
  const pending = app.click('Approve and save untested');
  await new Promise(setImmediate);
  assert.deepEqual([app.page.inert, app.page.headActions.inert, app.calls.length], [true, true, 1]);
  const off = app.click('Turn off');
  read('{}');
  await Promise.all([pending, off]);
  await app.confirmations[0]?.();
  assert.deepEqual([app.page.inert, app.calls.slice(1).map((call) => call.body.enabled)], [false, [true, false]], 'the last click wins');
});

test('a page that is opened again waits for the change of the one before', async () => {
  let answer;
  const app = await harness('mistral', { plugin: 'mistral', enabled: true, key_configured: true, key_source: 'server', values: { region: 'eu' } },
    (body) => new Promise((resolve) => { answer = () => resolve({ ...body }); }));
  const pending = app.click('Turn off');
  await new Promise(setImmediate);
  app.context.ocrSetup('mistral', { id: 'mistral' });
  await new Promise(setImmediate);
  assert.deepEqual(app.calls.map((call) => call.method), ['GET', 'PUT']);
  answer();
  await pending;
  await new Promise(setImmediate);
  assert.deepEqual(app.calls.map((call) => call.method), ['GET', 'PUT', 'GET']);
});

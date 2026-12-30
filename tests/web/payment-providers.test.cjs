const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

const addresses = {
  mistral: { eu: 'https://eu.example/ocr', global: 'https://global.example/ocr' },
  google: { eu: 'https://eu.google.example', us: 'https://us.google.example' },
};
async function harness(id, settings, respond = (body) => ({ ...settings, ...body }), secure = true) {
  const calls = [];
  let focused;
  const h = (tag, attrs = {}, ...children) => ({
    tag, attrs, ...attrs, value: attrs.value ?? '', children: children.flat(Infinity),
    append(...items) { this.children.push(...items.flat(Infinity)); },
    replaceChildren(...items) { this.children = items.flat(Infinity); },
    focus() { focused = this; },
    set textContent(text) { this.children = [text]; },
  });
  settings = { addresses, saved_keys: {}, key_problem: null, key_source: null, ...settings };
  const context = vm.createContext({
    window: { isSecureContext: secure }, currentOrg: 'org', S: { plugins: [], state: { organization: 'My Company' } }, h, icon: () => '', avatar: () => null, pluginMissing: () => [],
    inp: (value, attrs) => h('input', { value, ...attrs }), sel: (value, options, attrs) => h('select', { value, options, ...attrs }),
    rowItem: (...items) => h('div', {}, ...items), field: (...items) => h('div', {}, ...items),
    api: async (method, url, body) => {
      calls.push({ method, url, body: body && JSON.parse(JSON.stringify(body)) });
      if (method === 'GET') return settings;
      if (url.endsWith('template-schema')) return {};
      const response = respond(body, method);
      if (response instanceof Error) throw response;
      return { ...settings, ...response };
    },
  });
  const source = fs.readFileSync('web/app.js', 'utf8');
  const part = (from, to) => vm.runInContext(source.slice(source.indexOf(from), source.indexOf(to)), context);
  part('const OCR_PROVIDERS =', 'function pluginType(');
  part('const SETUP_SECTIONS =', 'const providerState =');
  part('function ocrSetup(', 'function apiCredentialsSettings(');
  const tree = context.ocrSetup(id);
  await new Promise(setImmediate);
  const walk = (node) => node && typeof node === 'object' ? [node, ...node.children.flatMap(walk)] : [];
  const nodes = () => walk(tree);
  const control = (label) => nodes().find((node) => node['aria-label'] === label);
  const button = (label) => nodes().find((node) => node.tag === 'button' && node.children.includes(label));
  return {
    context, calls, control, button, get focused() { return focused; },
    text: () => nodes().flatMap((node) => node.children.filter((child) => typeof child === 'string')).join(' '),
    click: async (label) => { const target = button(label); await target.onclick({ currentTarget: target }); },
  };
}

test('turning on Mistral approves the shown address and sends the key once', async () => {
  const app = await harness('mistral', { provider: 'mistral', region: 'eu', key_env: 'BC_MISTRAL_KEY' },
    (body) => ({ enabled: true, key_configured: true, key_source: 'saved', saved_keys: { mistral: { address: body.address, readable: true } }, address: body.address }));
  assert.match(app.text(), /POST https:\/\/eu\.example\/ocr/);
  app.control('Processing location').value = 'global';
  app.control('Processing location').onchange();
  assert.match(app.text(), /POST https:\/\/global\.example\/ocr/);
  app.control('API key').value = ' secret ';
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
  const app = await harness('mistral', { provider: 'mistral', region: '', key_env: '', key_problem: 'Protect the server first.' });
  assert.equal(app.control('API key'), undefined);
  assert.match(app.text(), /Protect the server first\./);
  // The environment variable still works.
  await app.click('Turn on');
  assert.equal(app.calls.at(-1).body.key_env, 'BC_MISTRAL_API_KEY');
});

test('a changed address is explained and needs an approval', async () => {
  const app = await harness('mistral', { enabled: true, provider: 'mistral', region: 'eu', address: addresses.mistral.eu, approval_required: true,
    saved_keys: { mistral: { address: 'https://old.example/ocr', readable: true } } });
  assert.match(app.text(), /Needs approval/);
  assert.match(app.text(), /is for https:\/\/old\.example\/ocr/);
  assert.ok(app.button('Approve and save'));
  await app.click('Remove API key');
  assert.deepEqual(app.calls.at(-1), { method: 'DELETE', url: '/api/payment-ocr/key/mistral', body: undefined });
});

test('a rejected save keeps what was entered', async () => {
  const app = await harness('azure', { provider: 'mistral', enabled: true, region: 'eu', key_env: 'BC_MISTRAL_KEY' }, () => new Error('Invalid Azure endpoint'));
  assert.match(app.text(), /This replaces Mistral OCR 4\.1/);
  app.control('Azure resource endpoint').value = 'https://example.com';
  app.control('API key').value = 'secret';
  await app.click('Turn on');
  assert.match(app.text(), /Invalid Azure endpoint/);
  assert.equal(app.control('API key').value, 'secret');
  const { body } = app.calls.at(-1);
  assert.equal(body.provider, 'azure');
  assert.equal(body.azure_tier, 'f0');
  assert.equal(body.key_env, 'BC_AZURE_DOCUMENT_KEY');
  assert.equal(body.region, undefined);
  assert.equal(body.mistral_template, undefined);
});

test('Google takes the content of the service account file', async () => {
  const app = await harness('google', { enabled: true, provider: 'google', region: 'us', key_env: 'BC_GOOGLE_COMPANY_X', google_project: 'project', google_processor: 'abc', google_version: 'v1' });
  app.control('Service account (JSON file)').files = [{ text: async () => '{"type":"service_account"}' }];
  await app.click('Save');
  const { body } = app.calls.at(-1);
  assert.equal(body.key, '{"type":"service_account"}');
  assert.equal(body.address, 'https://us.google.example');
  assert.deepEqual([body.google_project, body.google_processor, body.google_version, body.region, body.key_env],
    ['project', 'abc', 'v1', 'us', 'BC_GOOGLE_COMPANY_X']);
});

test('switching the organization while a file is read sends nothing', async () => {
  const app = await harness('google', { enabled: true, provider: 'google', region: 'eu' });
  app.control('Service account (JSON file)').files = [{ text: async () => { app.context.currentOrg = 'other'; return '{}'; } }];
  await app.click('Save');
  assert.equal(app.calls.length, 1);
});

test('settings can be saved without turning the provider on, and HTTP is pointed out', async () => {
  const app = await harness('mistral', { enabled: false, provider: 'mistral', region: 'eu' }, undefined, false);
  assert.match(app.text(), /This page uses HTTP/);
  await app.click('Save without turning on');
  assert.deepEqual([app.calls.at(-1).body.enabled, app.calls.at(-1).body.draft], [false, true]);
  // It would replace the provider that is on.
  const other = await harness('azure', { enabled: true, provider: 'mistral', region: 'eu' });
  assert.doesNotMatch(other.text(), /This page uses HTTP/);
  assert.equal(other.button('Save without turning on'), undefined);
});

test('Docling works without a key', async () => {
  const app = await harness('docling', { enabled: true, provider: 'docling', key_env: '', docling_endpoint: 'http://localhost:5001', docling_version: '2.0', monthly_page_limit: 500 });
  app.control('Monthly page limit').value = '0';
  await app.click('Save');
  const { body } = app.calls.at(-1);
  assert.deepEqual([body.docling_endpoint, body.docling_version, body.key_env, body.monthly_page_limit, body.region, body.key],
    ['http://localhost:5001', '2.0', '', 0, undefined, undefined]);
});

test('the monthly page limit is a whole number or empty', async () => {
  const app = await harness('mistral', { enabled: true, provider: 'mistral', region: 'eu', monthly_page_limit: 500 });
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

test('Mistral template supports removing, adding, reordering and restoring factory fields', async () => {
  const org = await harness('mistral', {
    enabled: true, provider: 'mistral', region: 'eu',
    mistral_template_fields: [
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
  await org.click('Save');
  assert.deepEqual(Array.from(org.calls.at(-1).body.mistral_template),
    ['totals.subtotal', 'invoice_details.due_date', 'items.quantity']);
  control('Reset to factory defaults').onclick();
  await org.click('Save');
  assert.equal(org.calls.at(-1).body.mistral_template, null);
});

test('Mistral template keeps focus on the moved section or field at either boundary', async () => {
  const org = await harness('mistral', {
    enabled: true, provider: 'mistral', region: 'eu',
    mistral_template_fields: [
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

const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

function harness() {
  const inputs = [], calls = [], refreshes = [], errors = [];
  let renders = 0;
  const h = (tag, attrs = {}, ...children) => {
    const listeners = {};
    const el = { tag, attrs, value: attrs.value ?? '', children,
      append(...items) { this.children.push(...items); },
      addEventListener(type, handler) { listeners[type] = handler; },
      async change(value) { this.value = value; await listeners.change({ target: this }); },
    };
    if (tag === 'input') inputs.push(el);
    return el;
  };
  const context = vm.createContext({ ...require('./roles.cjs'), ...require('./language.cjs'),
    currentOrg: 'org1',
    S: { orgs: [{ id: 'org1', name: 'Example', vat_number: 'AT123', skip_before: '' }], settings: {} },
    h, inp: (value, attrs) => h('input', { value, ...attrs }), sel: () => ({}),
    icon: () => null, iconUrl: () => '', rowItem: (...args) => args, languageRow: () => null,
    api: async (method, path, body) => { if (method === 'GET' && path === '/api/payment-ocr') return undefined; calls.push({ method, path, body: JSON.parse(JSON.stringify(body)) }); },
    reload: async (...keys) => { refreshes.push(keys); },
    render: () => { renders++; }, toast: () => {}, fail: (error) => { errors.push(error); },
  });
  const source = fs.readFileSync('web/app.js', 'utf8');
  vm.runInContext(source.slice(source.indexOf('function generalSettings()'), source.indexOf('function apiCredentialsSettings()')), context);
  context.generalSettings();
  return { inputs, calls, refreshes, errors, get renders() { return renders; } };
}

test('autosaving each year digit keeps the settings inputs in place', async () => {
  const app = harness();
  const date = app.inputs[2];
  // Native date controls can emit change for every digit of a valid year.
  for (const value of ['0002-12-05', '0020-12-05', '0202-12-05', '2026-12-05', '']) {
    await date.change(value);
    assert.equal(app.renders, 0, 'autosave must not replace the input being edited');
    assert.equal(app.calls.at(-1).body.skip_before, value);
  }
  assert.equal(app.calls.at(-1).method, 'PATCH');
  assert.equal(app.calls.at(-1).path, '/api/orgs/org1');
  assert.deepEqual(app.refreshes, Array(5).fill(['orgs', 'state']));
  assert.deepEqual(app.errors, []);
});

test('the price notice settings are saved, and the invoices load again', async () => {
  const app = harness();
  const percent = app.inputs.find((input) => input.attrs.max === 1000);
  await percent.change('50');
  const holds = app.inputs.find((input) => /Auto Accept waits/.test(input.attrs['aria-label']));
  await holds.attrs.onchange({ target: { checked: true } });
  assert.deepEqual(app.calls.map((call) => call.body), [{ price_notice_percent: 50 }, { price_notice_holds: true }]);
  assert.deepEqual(app.refreshes.at(-1), ['orgs', 'state', 'docs']);
});

test('saving another organization field does not interrupt the next field', async () => {
  const app = harness();
  await app.inputs[0].change('Renamed');
  await app.inputs[1].change('AT456');
  assert.deepEqual(app.calls.map((call) => call.body), [{ name: 'Renamed' }, { vat_number: 'AT456' }]);
  assert.equal(app.renders, 0);
  assert.deepEqual(app.errors, []);
});


test('vendor filter visibility autosaves and refreshes the sidebar', async () => {
  const app = harness();
  const toggle = app.inputs.find(el => el.attrs['aria-label'] === 'Show vendor invoice filters');
  assert.ok(toggle);
  assert.equal(toggle.attrs.role, 'switch');
  assert.equal(toggle.attrs.checked, true);
  await toggle.attrs.onchange({ target: { checked: false } });
  assert.deepEqual(app.calls.at(-1), { method: 'PUT', path: '/api/settings', body: { show_vendor_filters: false } });
  assert.deepEqual(app.refreshes.at(-1), ['settings']);
  assert.equal(app.renders, 1);
});

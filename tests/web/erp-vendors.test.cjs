const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

const walk = (node) => Array.isArray(node) ? node.flatMap(walk) : node && typeof node === 'object' ? [node, ...node.children.flatMap(walk)] : [];
const copy = (value) => value === undefined ? undefined : JSON.parse(JSON.stringify(value));
const settle = async () => { for (let round = 0; round < 8; round++) await new Promise(setImmediate); };
const source = fs.readFileSync('web/app.js', 'utf8');

function harness(answer) {
  const calls = [], confirms = [];
  const h = (tag, attrs = {}, ...children) => ({
    tag, attrs: attrs || {}, isConnected: true, children: children.flat(Infinity),
    replaceChildren(...nodes) { this.children = nodes.flat(Infinity); },
    get textContent() { return this.children.join(''); }, set textContent(value) { this.children = [value]; },
  });
  const context = vm.createContext({ ...require('./roles.cjs'), ...require('./language.cjs'),
    h, currentOrg: 'org', S: { vendors: [{ id: 'v1', name: 'Acme' }] }, queueMicrotask, setTimeout: () => 0, clearTimeout() {}, reload: async () => {},
    erpFailure: (error) => error.message, fmtTime: (value) => `time ${value}`, printIban: (value) => value.replace(/(.{4})(?=.)/g, '$1 '),
    confirmBox: (title, text, label, action) => confirms.push({ title, text, action }),
    api: async (method, path, body) => { calls.push({ method, path, body: copy(body) }); return copy(answer(method, path, body)); },
  });
  vm.runInContext(source.slice(source.indexOf('const ERP_VENDOR_FIELDS ='), source.indexOf('// ---------- bank data from the ERP')), context);
  const page = context.erpVendors();
  const text = () => walk(page).flatMap((node) => node.children.filter((child) => typeof child === 'string')).join(' ');
  const find = (label) => walk(page).find((node) => node.tag === 'button' && (node.children.includes(label) || node.attrs['aria-label'] === label));
  const press = async (label) => { assert.ok(find(label), label); find(label).attrs.onclick({}); await settle(); };
  return { context, calls, confirms, text, find, press };
}

const vendor = (extra) => ({ vendor: 'v1', name: 'Acme', record: 'S1', label: 'Acme', condition: 'synced', problem: null, version: 'x1', details: [], url: null, changed_at: null, changed_by: null, read_at: 1, ...extra });
const detail = (field, step, billcraft, erp, by_hand = false) => ({ field, step, billcraft, erp, by_hand });
const overview = (extra) => ({ revision: 'r1', company: 'C', supported: true, enabled: true, connected: true, vendors: [], unlinked: 0, history: [], ...extra });
const IBAN = 'AT611904300234573201', OTHER = 'DE89370400440532013000';

test('every field, condition and problem has its text', async () => {
  const names = (file, name) => [...fs.readFileSync(file, 'utf8').split(`enum ${name} {`)[1].split('\n}')[0].matchAll(/^    ([A-Z]\w+),/gm)].map((match) => match[1].replace(/(?!^)([A-Z])/g, '_$1').toLowerCase());
  const { context } = harness(() => overview());
  const keys = (name) => Object.keys(vm.runInContext(name, context)).sort();
  assert.deepEqual(keys('ERP_VENDOR_FIELDS'), names('src/financial/vendors/plan.rs', 'Field').sort());
  assert.deepEqual([...keys('ERP_VENDOR_PROBLEMS'), 'missing'].sort(), names('src/financial/vendors/storage.rs', 'Problem').sort());
  assert.deepEqual([...keys('ERP_VENDOR_TROUBLE'), 'reading', 'start', 'decide', 'waiting', 'synced'].sort(), names('src/financial/vendors.rs', 'Condition').sort());
  assert.deepEqual(keys('ERP_VENDOR_REASONS'), names('src/financial/vendors.rs', 'Reason').sort());
});

test('a missing connection, an old plugin and a sync that is off are explained', async () => {
  for (const [extra, expected] of [[{ revision: null }, /no ERP connection/], [{ supported: false }, /cannot sync vendors/], [{ enabled: false }, /sync is off/]]) {
    const app = harness(() => overview(extra));
    await settle();
    assert.match(app.text(), expected);
    assert.equal(app.find('Compare with the ERP'), undefined);
  }
});

test('the changes are shown before the sync starts', async () => {
  const waiting = vendor({ condition: 'start', details: [detail('website', 'from_erp', '', 'acme.example'), detail('contact_email', 'to_erp', 'a@acme.example', ''), detail('vat_id', 'conflict', 'ATU1', 'ATU2')] });
  const other = vendor({ vendor: 'v2', name: 'Bolt', version: 'x2', condition: 'start' });
  const app = harness((method) => method === 'GET' ? overview({ vendors: [waiting, other] }) : { changed: 0, ...overview({ vendors: [vendor()] }) });
  await settle();
  assert.match(app.text(), /Ready to start \(2\).*Website: empty → acme.example in BillCraft.*Email: empty → a@acme.example in the ERP.*VAT ID: BillCraft has ATU1, and the ERP has ATU2/);
  await app.press('Start all 2');
  assert.deepEqual(app.calls[1], { method: 'POST', path: '/api/erp-vendors/start', body: { revision: 'r1', vendors: [{ vendor: 'v1', version: 'x1' }, { vendor: 'v2', version: 'x2' }] } });
  assert.match(app.text(), /Started\. .*1 the same on both sides/);
});

test('a conflict is decided with the values that the person saw', async () => {
  const row = vendor({ condition: 'decide', details: [detail('vat_id', 'conflict', 'ATU1', 'ATU2'), detail('website', 'to_erp', 'a.example', '')] });
  const app = harness(() => overview({ vendors: [row] }));
  await settle();
  assert.equal(app.find("Use the ERP's Website for Acme"), undefined);
  await app.press("Use the ERP's VAT ID for Acme");
  assert.deepEqual(app.calls[1].body, { revision: 'r1', vendor: 'v1', field: 'vat_id', use: 'erp', billcraft: 'ATU1', erp: 'ATU2' });
  assert.equal(app.confirms.length, 0);
});

test('new bank details need a confirmation with the old and the new account', async () => {
  const row = vendor({ condition: 'decide', changed_by: 'Ada', changed_at: 5, details: [detail('bank', 'from_erp', `${IBAN} BKAUATWW`, OTHER)] });
  const app = harness(() => overview({ vendors: [row] }));
  await settle();
  assert.match(app.text(), /Last changed in the ERP time 5000 by Ada/);
  await app.press("Use the ERP's Bank details for Acme");
  assert.equal(app.calls.length, 1);
  assert.match(app.confirms[0].text, /Replace AT61 1904 3002 3457 3201 · BKAUATWW with DE89 3704 0044 0532 0130 00 in BillCraft/);
  app.confirms[0].action();
  await settle();
  assert.equal(app.calls[1].body.use, 'erp');
  await app.press("Keep BillCraft's Bank details for Acme");
  assert.match(app.confirms[1].text, /A person in the ERP then has to confirm/);
});

test('broken links, unfinished changes and the history are listed', async () => {
  const app = harness(() => overview({
    vendors: [vendor({ condition: 'missing' }), vendor({ condition: 'waiting', problem: 'not_allowed', details: [detail('bank', 'to_erp', IBAN, '', true)] })],
    history: [{ vendor: 'v1', field: 'name', source: 'erp', before: 'Acme', after: 'Acme AG', at: 7, person: 'Ada' }, { vendor: 'gone', field: 'website', source: 'billcraft', before: '', after: 'x', at: 8, person: null }],
  }));
  await settle();
  assert.match(app.text(), /no longer exists in the ERP. BillCraft deletes nothing.*A person in the ERP has to confirm it there.*may not change vendors.*Acme → Acme AG.*Changed in the ERP by Ada, time 7000.*Removed vendor.*Changed in BillCraft, time 8000/);
});

test('vendors without a link are linked or created only by a person', async () => {
  const entry = (id, name, matches = []) => ({ id, name, version: `${id}-1`, details: [['name', name], ['bank', IBAN]], url: null, matches });
  const found = { billcraft: [entry('v1', 'Acme', [{ id: 'S1', name: 'ACME', reason: 'vat_id' }])], erp: [entry('S1', 'ACME', [{ id: 'v1', name: 'Acme', reason: 'vat_id' }]), entry('S2', 'Bolt')], more: false };
  const app = harness((method, path) => path.endsWith('/unlinked') ? found : overview({ unlinked: 1 }));
  await settle();
  await app.press('Compare with the ERP');
  assert.match(app.text(), /Only in BillCraft \(1\).*Probably ACME: same VAT ID.*Only in the ERP \(2\)/);
  assert.equal(app.calls.length, 2);
  await app.press('Create Bolt in BillCraft');
  assert.match(app.confirms[0].text, /Bank details: AT61 1904/);
  app.confirms[0].action();
  await settle();
  assert.deepEqual(app.calls[2], { method: 'POST', path: '/api/erp-vendors/create', body: { revision: 'r1', record: 'S2', version: 'S2-1' } });
  await app.press('Compare with the ERP');
  await app.press('Link Acme to ACME');
  assert.deepEqual(app.calls[4], { method: 'PUT', path: '/api/erp-mappings', body: { revision: 'r1', subject: 'vendor', id: 'v1', target: 'S1' } });
});

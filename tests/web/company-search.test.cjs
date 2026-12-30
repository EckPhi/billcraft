const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

const source = fs.readFileSync('web/app.js', 'utf8');
const walk = (node) => Array.isArray(node) ? node.flatMap(walk) : node && typeof node === 'object' ? [node, ...node.children.flatMap(walk)] : [];
const text = (tree) => walk(tree).flatMap((node) => node.children.filter((child) => typeof child === 'string')).join(' ');

function harness(replies) {
  const calls = [];
  const h = (tag, attrs = {}, ...children) => {
    const node = { isConnected: true, tag, attrs: attrs || {}, value: attrs?.value ?? '', children: children.flat(Infinity).filter((child) => child != null), listeners: {}, addEventListener(event, listener) { node.listeners[event] = listener; },
      append(...nodes) { for (const child of nodes) { child.parent = node; node.children.push(child); } },
      replaceChildren(...nodes) { node.children = nodes.flat(Infinity).filter((child) => child != null); for (const child of node.children) child.parent = node; },
      querySelectorAll: (tag) => walk(node).filter((entry) => entry.tag === tag),
      remove() { node.parent.children = node.parent.children.filter((child) => child !== node); } };
    return node;
  };
  const context = vm.createContext({
    h, SUPPLIER_STATUS: { quota_reached: 'Limit reached' }, supplierCountry: (code) => code, crypto, currentOrg: 'org',
    fmtDate: (value) => value.slice(0, 10), inp: (value, attrs) => h('input', { value, ...attrs }), sel: (value, options, attrs) => h('select', { value, ...attrs }),
    field: (label, input) => h('div', {}, label, input),
    api: async (method, path, body) => { calls.push([path, JSON.parse(JSON.stringify(body))]); return replies.shift(); },
  });
  vm.runInContext(source.slice(source.indexOf('function reconcileCharge('), source.indexOf('const SUPPLIER_MATCH =')), context);
  return { context, calls };
}

const entry = (field, value, extra) => ({ field, value, origin: 'returned', retrieved_at: '2026-12-30T10:00:00Z', effective_from: null, effective_to: null, ...extra });
const candidate = (id, fields) => {
  const record = { source: 'Register', jurisdiction: 'AT', namespace: 'register', id };
  return { record, fields: fields.map((field) => ({ provenance: record, ...field })) };
};
const provider = (extra) => ({ id: 'p', capabilities: { jurisdictions: ['AT'], identifiers: [{ namespace: 'register', requires_holder: false }], company_search: { save: ['legal_name', 'registered_office'] }, policy: { charge: null }, ...extra } });
const button = (tree, label) => walk(tree).find((node) => node.tag === 'button' && node.children.includes(label));
const found = { status: 'ambiguous', more: true, candidates: [candidate('1', [entry('legal_name', 'Old GmbH', { effective_to: '2020-01-01' }), entry('legal_name', 'New GmbH'), entry('registered_office', 'Linz')]), candidate('2', [entry('legal_name', 'Other GmbH')])] };

test('a selected company fills in the form from its current record', async () => {
  const full = { status: 'candidates', candidates: [candidate('1', [entry('legal_name', 'New GmbH'), entry('registered_office', 'Hauptplatz 1, 4020 Linz')])] };
  const { context, calls } = harness([found, full]);
  const inputs = { name: { value: 'New' }, postal_address: { value: '' } };
  let source;
  const form = context.companySearchForm(provider(), inputs, 'org', new Map(), (next) => { source = next; });
  await button(form, 'Search').attrs.onclick();
  assert.equal(calls[0][0], '/api/company-search');
  assert.deepEqual(calls[0][1].seller, { jurisdiction: 'AT', legal_name: 'New', locality: '' });
  assert.match(text(form), /found more companies.*New GmbH.*Linz.*Register · register 1.*Other GmbH/);
  assert.deepEqual(inputs.name.value, 'New', 'nothing is filled in before a selection');
  await button(form, 'Select').attrs.onclick();
  assert.deepEqual(calls[1][1].seller.identifier, { namespace: 'register', value: '1' });
  assert.notEqual(calls[0][1].request_id, calls[1][1].request_id);
  assert.deepEqual(inputs, { name: { value: 'New GmbH' }, postal_address: { value: 'Hauptplatz 1, 4020 Linz' } });
  assert.match(text(form), /Filled in the name and address/);
  assert.deepEqual(JSON.parse(JSON.stringify(source)), { source: 'Register', jurisdiction: 'AT', namespace: 'register', id: '1',
    retrieved_at: '2026-12-30T10:00:00Z', name: 'New GmbH', postal_address: 'Hauptplatz 1, 4020 Linz' });
});

test('only details that the source lets us save are filled in', async () => {
  const { context } = harness([found]);
  const inputs = { name: { value: 'x' }, postal_address: { value: 'typed' } };
  const form = context.companySearchForm(provider({ identifiers: [], company_search: { save: ['legal_name'] } }), inputs, 'org', new Map(), () => {});
  await button(form, 'Search').attrs.onclick();
  await button(form, 'Select').attrs.onclick();
  assert.deepEqual(inputs, { name: { value: 'New GmbH' }, postal_address: { value: 'typed' } });
});

test('another selection leaves nothing of the first one, but keeps what a person typed', async () => {
  const first = candidate('1', [entry('legal_name', 'New GmbH'), entry('registered_office', 'Linz')]);
  const second = candidate('2', [entry('legal_name', 'Other GmbH'), entry('registered_office', '---'), entry('registered_office', 'Wien', { provenance: { jurisdiction: 'AT', namespace: 'register', id: '3' } })]);
  const { context } = harness([{ status: 'ambiguous', candidates: [first, second] }, { status: 'candidates', candidates: [second] }, { status: 'candidates', candidates: [second] }]);
  const inputs = { name: { value: 'x' }, postal_address: { value: '' } };
  const filledIn = new Map();
  let source;
  let form = context.companySearchForm(provider({ identifiers: [] }), inputs, 'org', filledIn, (next) => { source = next; });
  await button(form, 'Search').attrs.onclick();
  await button(form, 'Select').attrs.onclick();
  assert.equal(inputs.postal_address.value, 'Linz');
  assert.equal(source.id, '1');
  // Another register has its own form.
  form = context.companySearchForm(provider({ identifiers: [] }), inputs, 'org', filledIn, (next) => { source = next; });
  await button(form, 'Search').attrs.onclick();
  await button(form, 'Select').attrs.onclick();
  assert.deepEqual(inputs, { name: { value: 'Other GmbH' }, postal_address: { value: '' } });
  assert.equal(source.id, '2');
  assert.equal(source.postal_address, undefined);
  inputs.postal_address.value = 'Typed by hand';
  await button(form, 'Search').attrs.onclick();
  await button(form, 'Select').attrs.onclick();
  assert.equal(inputs.postal_address.value, 'Typed by hand');
});

test('another selection without an address keeps an edited one and offers to clear it', async () => {
  const first = candidate('1', [entry('legal_name', 'New GmbH'), entry('registered_office', 'Hauptplatz 1, 4020 Linz')]);
  const second = candidate('2', [entry('legal_name', 'Other GmbH')]);
  const { context } = harness([{ status: 'ambiguous', candidates: [first, second] }, { status: 'candidates', candidates: [second] }]);
  const inputs = { name: { value: 'x' }, postal_address: { value: '' } };
  const filledIn = new Map();
  let source;
  const search = async () => {
    const form = context.companySearchForm(provider({ identifiers: [] }), inputs, 'org', filledIn, (next) => { source = next; });
    await button(form, 'Search').attrs.onclick();
    await button(form, 'Select').attrs.onclick();
    return form;
  };
  assert.doesNotMatch(text(await search()), /kept/);
  inputs.postal_address.value = 'Ringstraße 1, 1010 Wien';
  const form = await search();
  assert.equal(inputs.name.value, 'Other GmbH');
  assert.equal(inputs.postal_address.value, 'Ringstraße 1, 1010 Wien');
  assert.equal(source.postal_address, undefined, 'the new source does not cover the kept address');
  assert.match(text(form), /edited address was kept/);
  button(form, 'Clear address').attrs.onclick();
  assert.equal(inputs.postal_address.value, '');
  assert.doesNotMatch(text(form), /was kept/);
});

test('only the selected record counts, and a replaced form changes nothing', async () => {
  const foreign = candidate('1', [entry('legal_name', 'Foreign GmbH')]);
  foreign.record.jurisdiction = 'DE';
  const { context } = harness([found, { status: 'candidates', candidates: [foreign] }, { status: 'candidates', candidates: [candidate('1', [entry('legal_name', 'New GmbH')])] }]);
  const inputs = { name: { value: 'x' }, postal_address: { value: '' } };
  const form = context.companySearchForm(provider(), inputs, 'org', new Map(), () => {});
  await button(form, 'Search').attrs.onclick();
  const select = button(form, 'Select');
  await select.attrs.onclick();
  assert.match(text(form), /another company/);
  form.isConnected = false;
  await select.attrs.onclick();
  assert.equal(inputs.name.value, 'x');
});

test('a failed search leaves the form usable', async () => {
  const { context } = harness([{ status: 'no_result', candidates: [] }, { status: 'unavailable', reason: 'quota_reached' }, found, { status: 'unavailable', candidates: [] }]);
  const inputs = { name: { value: 'x' }, postal_address: { value: '' } };
  const form = context.companySearchForm(provider(), inputs, 'org', new Map(), () => {});
  for (const message of [/No company found/, /Limit reached/]) {
    await button(form, 'Search').attrs.onclick();
    assert.match(text(form), message);
    assert.equal(button(form, 'Search').disabled, false);
  }
  await button(form, 'Search').attrs.onclick();
  await button(form, 'Select').attrs.onclick();
  assert.match(text(form), /New GmbH.*enter the vendor by hand/, 'another company can still be selected');
  assert.equal(inputs.name.value, 'x');
});

test('Enter during a lookup keeps its message, and a changed search ignores its answer', async () => {
  const full = { status: 'candidates', candidates: [candidate('1', [entry('legal_name', 'New GmbH')])] };
  let answer;
  const { context, calls } = harness([found, new Promise((resolve) => { answer = resolve; }), full]);
  const inputs = { name: { value: 'New' }, postal_address: { value: '' } };
  const form = context.companySearchForm(provider(), inputs, 'org', new Map(), () => {});
  await button(form, 'Search').attrs.onclick();
  const loading = button(form, 'Select').attrs.onclick();
  const name = walk(form).find((node) => node['aria-label'] === 'Company name' || node.attrs?.['aria-label'] === 'Company name');
  name.value = 'Other';
  name.listeners.keydown({ key: 'Enter', preventDefault() {} });
  assert.match(text(form), /Loading the company/);
  assert.equal(calls.length, 2);
  answer(full);
  await loading;
  assert.equal(inputs.name.value, 'New', 'the old selection fills in nothing');
  assert.match(text(form), /The search changed/);
  assert.doesNotMatch(text(form), /Loading the company/);
  await button(form, 'Select').attrs.onclick();
  assert.equal(inputs.name.value, 'New GmbH', 'the company can be selected again');
});

test('the source note follows the edits in the form', () => {
  const { context } = harness([]);
  const inputs = { name: context.h('input', { value: 'New GmbH' }), postal_address: context.h('textarea', { value: 'Linz' }) };
  const type = (key, value) => { inputs[key].value = value; inputs[key].listeners.input(); };
  const note = context.registerNote(inputs, { source: 'Register. Changed: number format', namespace: 'register', id: '1',
    retrieved_at: '2026-12-30T10:00:00Z', name: 'New GmbH', postal_address: 'Linz' });
  assert.match(text(note.element), /Source of the name and address: Register\. Changed: number format.*register 1 · Looked up 2026-12-30/);
  assert.doesNotMatch(text(note.element), /Changed in BillCraft/);
  type('name', 'New Austria GmbH');
  type('postal_address', 'Linz 2');
  assert.match(text(note.element), /Changed in BillCraft: name, address/);
  type('name', 'Mueller');
  type('postal_address', 'Linz');
  assert.match(text(note.element), /Changed in BillCraft: name .*goes away/, 'the note stays until the vendor is saved');
  type('name', 'New GmbH');
  assert.doesNotMatch(text(note.element), /Changed in BillCraft/);
  button(note.element, 'Remove note').attrs.onclick();
  assert.equal(text(note.element), '');
  assert.equal(note.get(), null);
});

test('lists show a short source, and nothing without one', () => {
  const { context } = harness([]);
  assert.equal(context.registerSummary({}), null);
  const summary = context.registerSummary({ register_source: { source: 'Full credit', namespace: 'register', id: '1', postal_address: 'Linz', changed: ['postal_address'] } });
  assert.equal(text(summary), 'Source of the address: register 1 · Changed in BillCraft: address');
  assert.equal(summary.attrs.title, 'Full credit');
});

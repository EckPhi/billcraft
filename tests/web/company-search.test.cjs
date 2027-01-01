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
    const node = { isConnected: true, get childElementCount() { return node.children.length; }, tag, attrs: attrs || {}, value: attrs?.value ?? '', children: children.flat(Infinity).filter((child) => child != null), listeners: {}, addEventListener(event, listener) { node.listeners[event] = listener; },
      append(...nodes) { for (const child of nodes) { child.parent = node; node.children.push(child); } },
      replaceChildren(...nodes) { node.children = nodes.map((child) => child ?? String(child)); for (const child of node.children) if (typeof child === 'object') child.parent = node; },
      querySelectorAll: (tag) => walk(node).filter((entry) => entry.tag === tag),
      remove() { node.parent.children = node.parent.children.filter((child) => child !== node); } };
    return node;
  };
  const context = vm.createContext({ ...require('./language.cjs'),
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
const formInputs = (context, name, postal_address) => ({ name: context.h('input', { value: name }), postal_address: context.h('textarea', { value: postal_address }) });
const button = (tree, label) => walk(tree).find((node) => node.tag === 'button' && node.children.includes(label));
const found = { status: 'ambiguous', more: true, candidates: [candidate('1', [entry('legal_name', 'Old GmbH', { effective_to: '2020-01-01' }), entry('legal_name', 'New GmbH'), entry('registered_office', 'Linz')]), candidate('2', [entry('legal_name', 'Other GmbH')])] };

test('a selected company fills in the form from its current record', async () => {
  const full = { status: 'candidates', candidates: [candidate('1', [entry('legal_name', 'New GmbH'), entry('registered_office', 'Hauptplatz 1, 4020 Linz')])] };
  const { context, calls } = harness([found, full]);
  const inputs = formInputs(context, 'New', '');
  const register = context.registerDetails(inputs);
  const form = context.companySearchForm(provider(), inputs, 'org', register);
  await button(form, 'Search').attrs.onclick();
  assert.equal(calls[0][0], '/api/company-search');
  assert.deepEqual(calls[0][1].seller, { jurisdiction: 'AT', legal_name: 'New', locality: '' });
  assert.match(text(form), /found more companies.*New GmbH.*Linz.*Register · register 1.*Other GmbH/);
  assert.deepEqual(inputs.name.value, 'New', 'nothing is filled in before a selection');
  await button(form, 'Select').attrs.onclick();
  assert.deepEqual(calls[1][1].seller.identifier, { namespace: 'register', value: '1' });
  assert.notEqual(calls[0][1].request_id, calls[1][1].request_id);
  assert.deepEqual([inputs.name.value, inputs.postal_address.value], ['New GmbH', 'Hauptplatz 1, 4020 Linz']);
  assert.match(text(form), /Filled in the name and address/);
  assert.deepEqual(JSON.parse(JSON.stringify(register.source())), { source: 'Register', jurisdiction: 'AT', namespace: 'register', id: '1',
    retrieved_at: '2026-12-30T10:00:00Z', name: 'New GmbH', postal_address: 'Hauptplatz 1, 4020 Linz' });
});

test('only details that the source lets us save are filled in', async () => {
  const { context } = harness([found]);
  const inputs = formInputs(context, 'x', 'typed');
  const form = context.companySearchForm(provider({ identifiers: [], company_search: { save: ['legal_name'] } }), inputs, 'org', context.registerDetails(inputs));
  await button(form, 'Search').attrs.onclick();
  await button(form, 'Select').attrs.onclick();
  assert.deepEqual([inputs.name.value, inputs.postal_address.value], ['New GmbH', 'typed']);
});

test('another selection leaves nothing of the first one, but keeps what a person typed', async () => {
  const first = candidate('1', [entry('legal_name', 'New GmbH'), entry('registered_office', 'Linz')]);
  const second = candidate('2', [entry('legal_name', 'Other GmbH'), entry('registered_office', '---'), entry('registered_office', 'Wien', { provenance: { jurisdiction: 'AT', namespace: 'register', id: '3' } })]);
  const { context } = harness([{ status: 'ambiguous', candidates: [first, second] }, { status: 'candidates', candidates: [second] }, { status: 'candidates', candidates: [second] }]);
  const inputs = formInputs(context, 'x', '');
  const register = context.registerDetails(inputs);
  let form = context.companySearchForm(provider({ identifiers: [] }), inputs, 'org', register);
  await button(form, 'Search').attrs.onclick();
  await button(form, 'Select').attrs.onclick();
  assert.equal(inputs.postal_address.value, 'Linz');
  assert.equal(register.source().id, '1');
  // Another register has its own form.
  form = context.companySearchForm(provider({ identifiers: [] }), inputs, 'org', register);
  await button(form, 'Search').attrs.onclick();
  await button(form, 'Select').attrs.onclick();
  assert.deepEqual([inputs.name.value, inputs.postal_address.value], ['Other GmbH', '']);
  assert.equal(register.source().id, '2');
  assert.equal(register.source().postal_address, undefined);
  inputs.postal_address.value = 'Typed by hand';
  await button(form, 'Search').attrs.onclick();
  await button(form, 'Select').attrs.onclick();
  assert.equal(inputs.postal_address.value, 'Typed by hand');
});

test('an edited value of the previous company blocks saving until the person resolves it', async () => {
  const first = candidate('1', [entry('legal_name', 'New GmbH'), entry('registered_office', 'Hauptplatz 1, 4020 Linz')]);
  const second = candidate('2', [entry('legal_name', 'Other GmbH')]);
  const both = { status: 'ambiguous', candidates: [first, second] };
  const only = { status: 'candidates', candidates: [second] };
  const start = async (edited) => {
    const { context } = harness([both, only, { status: 'no_result', candidates: [] }, only, { status: 'candidates', candidates: [first] }]);
    const inputs = formInputs(context, 'x', '');
    const register = context.registerDetails(inputs);
    const form = context.companySearchForm(provider({ identifiers: [] }), inputs, 'org', register);
    const search = () => button(form, 'Search').attrs.onclick();
    const select = async () => { await search(); assert.doesNotMatch(text(form), /null/); await button(form, 'Select').attrs.onclick(); };
    await select();
    assert.equal(register.unresolved(), undefined);
    inputs.postal_address.value = edited;
    await select();
    assert.equal(inputs.name.value, 'Other GmbH');
    assert.equal(inputs.postal_address.value, edited);
    assert.equal(register.source().postal_address, undefined, 'the new source does not cover the old address');
    return { inputs, register, search, select, warning: () => text(register.beside.postal_address) };
  };

  // Neither another search nor another selection without an address hides the warning.
  let form = await start('Hauptplatz 1, 2nd floor, 4020 Linz');
  assert.match(form.warning(), /filled in from register 1 and then edited/);
  await form.search();
  assert.equal(form.register.unresolved(), 'postal_address');
  await form.select();
  assert.match(form.warning(), /filled in from register 1/);
  await form.select();
  assert.equal(form.inputs.postal_address.value, 'Hauptplatz 1, 4020 Linz', 'a selection with an address replaces it');
  assert.equal(form.register.unresolved(), undefined);
  assert.equal(form.warning(), '');

  form = await start('Hauptplatz 1, 2nd floor, 4020 Linz');
  button(form.register.beside.postal_address, 'Clear address').attrs.onclick();
  assert.deepEqual([form.inputs.postal_address.value, form.register.unresolved(), form.warning()], ['', undefined, '']);

  form = await start('Ringstraße 1, 1010 Wien');
  button(form.register.beside.postal_address, 'I entered it myself').attrs.onclick();
  assert.deepEqual([form.inputs.postal_address.value, form.register.unresolved(), form.warning()], ['Ringstraße 1, 1010 Wien', undefined, '']);

  form = await start('Ringstraße 1, 1010 Wien');
  const type = (value) => { form.inputs.postal_address.value = value; form.inputs.postal_address.listeners.input(); };
  type('');
  assert.deepEqual([form.register.unresolved(), form.warning()], [undefined, '']);
  type('Ringstraße 1, 1010 Wien');
  assert.equal(form.register.unresolved(), 'postal_address', 'Undo brings the value back, and the warning with it');
  assert.match(form.warning(), /filled in from register 1/);

  // The same if the field was emptied before the next selection.
  form = await start('');
  assert.deepEqual([form.register.unresolved(), form.warning()], [undefined, '']);
  type('Hauptplatz 1, 4020 Linz');
  assert.equal(form.register.unresolved(), 'postal_address');
});

test('only the selected record counts, and a replaced form changes nothing', async () => {
  const foreign = candidate('1', [entry('legal_name', 'Foreign GmbH')]);
  foreign.record.jurisdiction = 'DE';
  const { context } = harness([found, { status: 'candidates', candidates: [foreign] }, { status: 'candidates', candidates: [candidate('1', [entry('legal_name', 'New GmbH')])] }]);
  const inputs = formInputs(context, 'x', '');
  const form = context.companySearchForm(provider(), inputs, 'org', context.registerDetails(inputs));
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
  const inputs = formInputs(context, 'x', '');
  const form = context.companySearchForm(provider(), inputs, 'org', context.registerDetails(inputs));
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
  const inputs = formInputs(context, 'New', '');
  const form = context.companySearchForm(provider(), inputs, 'org', context.registerDetails(inputs));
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
  const register = context.registerDetails(inputs, { source: 'Register. Changed: number format', namespace: 'register', id: '1',
    retrieved_at: '2026-12-30T10:00:00Z', name: 'New GmbH', postal_address: 'Linz' });
  assert.match(text(register.note), /Source of the name and address: Register\. Changed: number format.*register 1 · Looked up 2026-12-30/);
  assert.doesNotMatch(text(register.note), /Changed in BillCraft/);
  type('name', 'New Austria GmbH');
  type('postal_address', 'Linz 2');
  assert.match(text(register.note), /Changed in BillCraft: name, address/);
  type('name', 'Mueller');
  type('postal_address', 'Linz');
  assert.match(text(register.note), /Changed in BillCraft: name .*goes away/, 'the note stays until the vendor is saved');
  type('name', 'New GmbH');
  assert.doesNotMatch(text(register.note), /Changed in BillCraft/);
  button(register.note, 'Remove note').attrs.onclick();
  assert.equal(text(register.note), '');
  assert.equal(register.source(), null);
});

test('lists show a short source, and nothing without one', () => {
  const { context } = harness([]);
  assert.equal(context.registerSummary({}), null);
  const summary = context.registerSummary({ register_source: { source: 'Full credit', namespace: 'register', id: '1', postal_address: 'Linz', changed: ['postal_address'] } });
  assert.equal(text(summary), 'Source of the address: register 1 · Changed in BillCraft: address');
  assert.equal(summary.attrs.title, 'Full credit');
});

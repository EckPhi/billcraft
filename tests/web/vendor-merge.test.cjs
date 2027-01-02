const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

const source = fs.readFileSync('web/app.js', 'utf8');
const cut = (from, to) => source.slice(source.indexOf(from), source.indexOf(to));

const REVIEW = {
  version: 'v', keep: { id: 'a', name: 'Acme' }, duplicate: { id: 'b', name: 'ACME GmbH', domains: ['acme.test'] },
  differences: [
    { field: 'name', keep: ['Acme'], duplicate: ['ACME GmbH'], fuller: null },
    { field: 'bank', keep: ['', ''], duplicate: ['AT611904300234573201', ''], fuller: 'duplicate' },
    { field: 'acceptance', keep: ['auto_accepted'], duplicate: ['manual_review'], fuller: null },
  ],
  erp: [{ key: 'c/One', erp: 'Odoo', company: 'One', keep: { id: 'V1', label: 'Acme' }, duplicate: { id: 'V2', label: 'Acme' } }],
  invoices: 2, pending: 1, rules: ['Hosting'], disabled_rules: [],
};

function open(review = REVIEW) {
  const requests = [];
  const h = (tag, attrs, ...children) => ({
    tag, attrs: attrs || {}, children: children.flat(Infinity).filter((child) => child !== null && child !== undefined),
    replaceChildren(...items) { this.children = items; }, dispatchEvent() {},
  });
  const ctx = vm.createContext({ ...require('./language.cjs'),
    PAYMENT_METHODS: { transfer: 'Transfer', direct_debit: 'Direct debit', paid: 'Already paid' },
    h, Event: class {}, currentOrg: 'o', S: { vendors: [REVIEW.keep, REVIEW.duplicate] }, toast() {}, render() {}, async reload() {},
    field: (label, input) => h('div', {}, label, input), registerSummary: () => null, disabledRulesNote: () => '',
    checkbox: (label) => Object.assign(h('label', {}, label), { input: h('input') }),
    sel: (value, options, attrs) => Object.assign(h('select', attrs), { value }),
    modal(title, body, actions) { ctx.dialog = { title, body, action: actions[0] }; },
    async api(method, path, body) { requests.push([method, path, body]); return method === 'GET' ? review : { vendor: REVIEW.keep }; },
  });
  vm.runInContext(cut('const plainText =', 'const VENDOR_COMPARE') + cut('const plainIban =', 'const otherIban')
    + cut('function vendorsNamed(', 'function inboxVendorPicker(') + cut('const RHYTHMS =', 'function vendorForm(') + cut('const MERGE_LABELS =', 'function vendorsPage('), ctx);
  const nodes = (node) => typeof node === 'object' ? [node, ...node.children.flatMap(nodes)] : [];
  const text = (node) => typeof node === 'object' ? node.children.map(text).join(' ') : String(node);
  return { ctx, requests, all: () => ctx.dialog.body.flatMap(nodes), text: () => ctx.dialog.body.map(text).join(' ') };
}

test('a merge shows what differs and sends the choices', async () => {
  const { ctx, requests, all, text } = open();
  ctx.mergeVendors(REVIEW.keep);
  const { action } = ctx.dialog;
  assert.ok(action.confirm, 'the person has to confirm');
  await assert.rejects(action.onclick(), /Choose the duplicate/);
  const picker = all().find((node) => node.tag === 'select');
  picker.value = 'b';
  await picker.attrs.onchange();
  assert.match(text(), /AT61 1904 3002 3457 3201/);
  assert.match(text(), /2 invoices move to Acme\. 1 of them is in the Inbox/);
  assert.match(text(), /acme\.test.*Hosting/);
  await assert.rejects(action.onclick(), /Choose which ERP vendor/);
  const radios = all().filter((node) => node.attrs.type === 'radio');
  assert.deepEqual(Array.from(radios, (radio) => radio.attrs.checked), [true, false, false, true, false, true, false, false]);
  radios[1].attrs.onchange();
  radios[7].attrs.onchange();
  await action.onclick();
  assert.deepEqual(JSON.parse(JSON.stringify(requests.at(-1))), ['POST', '/api/vendors/a/merge/b', {
    version: 'v', choices: { name: 'duplicate', bank: 'duplicate', acceptance: 'duplicate' }, erp: { 'c/One': 'duplicate' } }]);
});

test('another name finds the merged vendor, but a name of its own counts more', () => {
  const { ctx } = open();
  const merged = { id: 'a', name: 'Acme', other_names: ['ACME GmbH', 'Bolt'] };
  const bolt = { id: 'c', name: 'Bolt' };
  const find = (name) => ctx.vendorsNamed([merged, bolt], name).map((vendor) => vendor.id).join();
  assert.equal(find(' acme gmbh '), 'a');
  assert.equal(find('bolt'), 'c');
  assert.equal(find(''), '');
});

test('a chosen rhythm wins over none, and has a name', async () => {
  const differences = [{ field: 'rhythm', keep: [''], duplicate: ['two_months'], fuller: 'duplicate' }];
  const { ctx, requests, all, text } = open({ ...REVIEW, differences, erp: [] });
  ctx.mergeVendors(REVIEW.keep);
  const picker = all().find((node) => node.tag === 'select');
  picker.value = 'b';
  await picker.attrs.onchange();
  assert.match(text(), /Regular invoices.*Automatic.*Every two months/);
  await ctx.dialog.action.onclick();
  assert.equal(requests.at(-1)[2].choices.rhythm, 'duplicate');
});

test('auto accept against ignore has no default', async () => {
  const differences = [{ field: 'acceptance', keep: ['auto_accepted'], duplicate: ['ignored'], fuller: null }];
  const { ctx, requests, all } = open({ ...REVIEW, differences, erp: [] });
  ctx.mergeVendors(REVIEW.keep);
  const picker = all().find((node) => node.tag === 'select');
  picker.value = 'b';
  await picker.attrs.onchange();
  await assert.rejects(ctx.dialog.action.onclick(), /email invoices/);
  all().filter((node) => node.attrs.type === 'radio')[1].attrs.onchange();
  await ctx.dialog.action.onclick();
  assert.equal(requests.at(-1)[2].choices.acceptance, 'duplicate');
});

test('two different usual ways of payment have no default', async () => {
  const differences = [{ field: 'usual_payment', keep: ['transfer'], duplicate: ['direct_debit'], fuller: null }];
  const { ctx, requests, all, text } = open({ ...REVIEW, differences, erp: [] });
  ctx.mergeVendors(REVIEW.keep);
  const picker = all().find((node) => node.tag === 'select');
  picker.value = 'b';
  await picker.attrs.onchange();
  assert.match(text(), /Usually paid by.*Transfer.*Direct debit/);
  await assert.rejects(ctx.dialog.action.onclick(), /usually paid/);
  all().filter((node) => node.attrs.type === 'radio')[1].attrs.onchange();
  await ctx.dialog.action.onclick();
  assert.equal(requests.at(-1)[2].choices.usual_payment, 'duplicate');
});

test('the vendors page lists vendors of every channel, also in German', () => {
  const h = (tag, attrs, ...children) => ({
    tag, children: children.flat(Infinity).filter((child) => child !== null && child !== undefined), value: '',
    append(...items) { this.children.push(...items); }, replaceChildren(...items) { this.children = items; }, addEventListener() {},
  });
  const { load } = require('./language.cjs');
  for (const language of ['en', 'de']) {
    const ctx = vm.createContext({ ...load(['en'], language), h, inp: () => h('input'), sel: () => h('select'), can: () => true, only: (_role, node) => node,
      avatar: () => null, vendorWebsite: () => '', registerSummary: () => null, icon: () => null, pageHead: () => null, vendorForm() {},
      S: {
        vendors: ['None', 'Mail', 'Site', 'Both'].map((name) => ({ id: name, name, domains: name === 'Mail' || name === 'Both' ? ['a.example'] : [] })),
        docs: ['Site', 'Both'].map((vendor_id) => ({ vendor_id, integration_id: 'i', provider: 'plugin' })),
      } });
    vm.runInContext(cut('function vendorsPage(', '// ---------- export ----------'), ctx);
    const text = (node) => typeof node === 'object' ? node.children.map(text).join(' ') : String(node);
    const page = text(ctx.vendorsPage());
    for (const name of ['None', 'Mail', 'Site', 'Both', language === 'de' ? 'Lieferanten aus E-Mails und Integrationen' : 'Email and Integration Vendors']) assert.ok(page.includes(name), name);
  }
});

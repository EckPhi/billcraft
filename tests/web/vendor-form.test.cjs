const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

function open(vendor, fail) {
  const requests = [], reloads = [], made = {};
  const h = (tag, attrs, ...children) => {
    const node = { tag, attrs: attrs || {}, value: attrs?.value ?? '', children, reportValidity: () => true };
    if (attrs?.['aria-label']) made[attrs['aria-label']] = node;
    return node;
  };
  let actions;
  const ctx = vm.createContext({
    h, currentOrg: 'org', inp: (value, attrs) => h('input', { value, ...attrs }), sel: (value, options, attrs) => h('select', { value, ...attrs }), field: () => null, toast() {}, render() {}, renderInPlace: () => reloads.push('shown'), mailDecisions: () => null, companySearch: () => null,
    registerDetails: () => ({ beside: {}, unresolved: () => null, source: () => null }), modal: (_title, _body, list) => { actions = list; },
    reload: async (...what) => { reloads.push(what); }, api: async (method, path, body) => { requests.push(JSON.parse(JSON.stringify({ method, path, body }))); if (fail) throw new Error('changed'); },
  });
  const source = fs.readFileSync('web/app.js', 'utf8');
  vm.runInContext(source.slice(source.indexOf('const plainIban ='), source.indexOf('// What the invoice says about the seller'))
    + source.slice(source.indexOf('const RHYTHMS ='), source.indexOf('const MERGE_LABELS')), ctx);
  ctx.vendorForm({ vendor });
  return { requests, reloads, made, save: () => actions[0].onclick() };
}
const vendor = { id: 'v1', name: 'Acme', vat_id: 'ATU1', iban: 'AT1', bic: 'B1', domains: ['a.example'], sender_addresses: [], website: null };

test('an edit sends only what the person changed, with the value they saw', async () => {
  const form = open(vendor);
  form.made['Email domains'].value = 'a.example\nb.example';
  form.made.Website.value = 'acme.example';
  await form.save();
  assert.deepEqual(form.requests[0].body, { website: 'acme.example', domains: ['a.example', 'b.example'], remove_register_source: false, expected: { website: '', domains: ['a.example'] } });
});

test('the rhythm of invoices is sent when a person chooses another one', async () => {
  const form = open({ ...vendor, rhythm: 'automatic' });
  assert.equal(form.made['Regular invoices'].value, 'automatic');
  form.made['Regular invoices'].value = 'off';
  await form.save();
  assert.deepEqual(form.requests[0].body, { rhythm: 'off', remove_register_source: false, expected: { rhythm: 'automatic' } });
});

test('an account always goes as a whole, and a conflict loads the current details', async () => {
  const form = open(vendor, true);
  form.made.IBAN.value = 'AT2';
  await assert.rejects(form.save(), /changed/);
  assert.deepEqual(form.requests[0].body, { iban: 'AT2', bic: 'B1', other_accounts: [], remove_register_source: false, expected: { iban: 'AT1', bic: 'B1', other_accounts: [] } });
  assert.deepEqual(form.reloads, [['vendors'], 'shown']);
});

test('other accounts have one line each, with or without a BIC', async () => {
  const other_accounts = [{ iban: 'DE89370400440532013000', bic: 'COBADEFF' }];
  const form = open({ ...vendor, other_accounts });
  const box = form.made['Other bank accounts'];
  assert.equal(box.value, 'DE89 3704 0044 0532 0130 00 COBADEFF');
  box.value += '\n\n at61 1904 3002 3457 3201 \nGB82WEST12345698765432 westgb22xxx';
  await form.save();
  assert.deepEqual(form.requests[0].body, { iban: 'AT1', bic: 'B1', other_accounts: [...other_accounts,
    { iban: 'AT611904300234573201', bic: '' }, { iban: 'GB82WEST12345698765432', bic: 'WESTGB22XXX' }],
  remove_register_source: false, expected: { iban: 'AT1', bic: 'B1', other_accounts } });
});

test('a new vendor is sent completely', async () => {
  const form = open(undefined);
  form.made['Vendor name'].value = 'Bolt';
  await form.save();
  assert.equal(form.requests[0].method, 'POST');
  assert.equal(form.requests[0].body.name, 'Bolt');
  assert.equal('expected' in form.requests[0].body, false);
});

const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

function open(vendor, fail) {
  const requests = [], reloads = [], made = {}, nodes = [];
  const h = (tag, attrs, ...children) => {
    const node = { tag, attrs: attrs || {}, value: attrs?.value ?? '', children, reportValidity: () => true, focus() {}, replaceChildren(...list) { node.children = list; } };
    nodes.push(node);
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
  const accounts = () => nodes.find((node) => node.attrs.class === 'vendor-accounts').children.map(({ children: [choice, iban, bic, remove] }) =>
    ({ iban, bic, standard: choice.children[0].attrs, remove: remove.attrs.onclick }));
  const add = () => nodes.find((node) => node.children.includes('Add bank account')).attrs.onclick();
  return { requests, reloads, made, accounts, add, save: () => actions[0].onclick() };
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
  form.accounts()[0].iban.value = 'AT2';
  await assert.rejects(form.save(), /changed/);
  assert.deepEqual(form.requests[0].body, { iban: 'AT2', bic: 'B1', other_accounts: [], remove_register_source: false, expected: { iban: 'AT1', bic: 'B1', other_accounts: [] } });
  assert.deepEqual(form.reloads, [['vendors'], 'shown']);
});

test('the accounts are a list with a default one', async () => {
  const other_accounts = [{ iban: 'DE89370400440532013000', bic: 'COBADEFF' }];
  const expected = { iban: 'AT1', bic: 'B1', other_accounts };
  const sent = async (change) => {
    const form = open({ ...vendor, other_accounts });
    assert.deepEqual(form.accounts().map(({ iban, bic, standard }) => [iban.value, bic.value, Boolean(standard.checked)]),
      [['AT1', 'B1', true], ['DE89 3704 0044 0532 0130 00', 'COBADEFF', false]]);
    change(form);
    await form.save();
    const { remove_register_source, expected: before, ...body } = form.requests[0].body;
    if (Object.keys(body).length) assert.deepEqual(before, expected);
    return body;
  };
  assert.deepEqual(await sent((form) => { form.add(); }), {}, 'an empty line changes nothing');
  assert.deepEqual(await sent((form) => {
    form.add();
    Object.assign(form.accounts()[2].iban, { value: ' at61 1904 3002 3457 3201 ' });
    Object.assign(form.accounts()[2].bic, { value: 'bkauatww' });
  }), { iban: 'AT1', bic: 'B1', other_accounts: [...other_accounts, { iban: 'AT611904300234573201', bic: 'BKAUATWW' }] });
  assert.deepEqual(await sent((form) => form.accounts()[1].standard.onchange()),
    { iban: 'DE89370400440532013000', bic: 'COBADEFF', other_accounts: [{ iban: 'AT1', bic: 'B1' }] });
  assert.deepEqual(await sent((form) => {
    form.accounts()[0].remove();
    assert.equal(form.accounts()[0].standard.checked, true, 'the next one is the default');
  }), { iban: 'DE89370400440532013000', bic: 'COBADEFF', other_accounts: [] });
  assert.deepEqual(await sent((form) => { form.accounts()[0].remove(); form.accounts()[0].remove(); }), { iban: '', bic: '', other_accounts: [] });
  await assert.rejects(sent((form) => { form.accounts()[1].iban.value = ''; }), /Enter an IBAN/);
});

test('a new vendor is sent completely', async () => {
  const form = open(undefined);
  form.made['Vendor name'].value = 'Bolt';
  await form.save();
  assert.equal(form.requests[0].method, 'POST');
  assert.equal(form.requests[0].body.name, 'Bolt');
  assert.equal('expected' in form.requests[0].body, false);
});

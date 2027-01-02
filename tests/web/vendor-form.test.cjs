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
  const ctx = vm.createContext({ ...require('./language.cjs'),
    PAYMENT_METHODS: { transfer: 'Transfer', direct_debit: 'Direct debit', paid: 'Already paid' },
    h, icon: () => null, currentOrg: 'org', inp: (value, attrs) => h('input', { value, ...attrs }), sel: (value, options, attrs) => h('select', { value, ...attrs }), field: () => null, toast() {}, render() {}, renderInPlace: () => reloads.push('shown'), mailDecisions: () => null, vendorLayouts: () => null, companySearch: () => null,
    registerDetails: () => ({ beside: {}, unresolved: () => null, source: () => null }), modal: (_title, _body, list) => { actions = list; },
    reload: async (...what) => { reloads.push(what); }, api: async (method, path, body) => { requests.push(JSON.parse(JSON.stringify({ method, path, body }))); if (fail) throw new Error('changed'); },
  });
  const source = fs.readFileSync('web/app.js', 'utf8');
  vm.runInContext(source.slice(source.indexOf('const plainIban ='), source.indexOf('// What the invoice says about the seller'))
    + source.slice(source.indexOf('const RHYTHMS ='), source.indexOf('const MERGE_LABELS')), ctx);
  ctx.vendorForm({ vendor });
  const press = (label) => nodes.findLast((node) => node.tag === 'button' && (node.attrs['aria-label'] === label || node.children.includes(label))).attrs.onclick();
  return { requests, reloads, made, press, save: () => actions[0].onclick() };
}
const vendor = { id: 'v1', name: 'Acme', vat_id: 'ATU1', iban: 'AT1', bic: 'B1', domains: ['a.example'], sender_addresses: [], website: null };
const vendorWithout = { ...vendor, iban: '', bic: '' };
const AT = 'AT611904300234573201', DE = 'DE89370400440532013000', GB = 'GB82WEST12345698765432';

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
  form.press('Edit AT1');
  Object.assign(form.made.IBAN, { value: DE });
  Object.assign(form.made.BIC, { value: '' });
  await assert.rejects(form.save(), /changed/);
  assert.deepEqual(form.requests[0].body, { iban: DE, bic: '', other_accounts: [], remove_register_source: false, expected: { iban: 'AT1', bic: 'B1', other_accounts: [] } });
  assert.deepEqual(form.reloads, [['vendors'], 'shown']);
});

test('the default account stands on top, and the person can change the list', async () => {
  const other_accounts = [{ iban: DE, bic: 'COBADEFF' }];
  const sent = async (change, start = { ...vendor, iban: AT, other_accounts }) => {
    const form = open(start);
    change(form);
    await form.save();
    const { remove_register_source, expected, ...body } = form.requests[0].body;
    if (Object.keys(body).length) assert.deepEqual(expected, { iban: start.iban, bic: start.bic, other_accounts: start.other_accounts || [] });
    return body;
  };
  const type = (form, iban, bic = '') => { form.made.IBAN.value = iban; form.made.BIC.value = bic; };
  const at = { iban: AT, bic: 'B1' }, added = { iban: GB, bic: 'WESTGB22' };

  assert.deepEqual(await sent((form) => { form.press('Add IBAN'); }), {}, 'empty fields change nothing');
  assert.deepEqual(await sent((form) => { form.press('Edit AT61 1904 3002 3457 3201'); form.press('Done'); }), {}, 'neither does a look');
  assert.deepEqual(await sent((form) => { form.press('Add IBAN'); type(form, 'gb82 west 1234 5698 7654 32', 'westgb22'); }),
    { ...at, other_accounts: [...other_accounts, added] }, 'saving takes over open fields');
  assert.deepEqual(await sent((form) => form.press('Make DE89 3704 0044 0532 0130 00 the default')),
    { ...other_accounts[0], other_accounts: [{ iban: AT, bic: '' }] }, 'text that is no BIC does not block the change');
  assert.deepEqual(await sent((form) => form.press('Delete AT61 1904 3002 3457 3201')), { ...other_accounts[0], other_accounts: [] });
  assert.deepEqual(await sent((form) => { form.press('Edit DE89 3704 0044 0532 0130 00'); type(form, GB, 'WESTGB22'); form.press('Done'); }), { ...at, other_accounts: [added] });
  assert.deepEqual(await sent((form) => { form.press('Edit DE89 3704 0044 0532 0130 00'); type(form, GB); form.press('Cancel'); }), {});
  assert.deepEqual(await sent((form) => { form.press('Add IBAN'); type(form, GB); }, vendorWithout), { iban: GB, bic: '', other_accounts: [] }, 'the first one is the default');
  assert.deepEqual(await sent((form) => { form.press('Add IBAN'); type(form, GB); }, { ...vendorWithout, bic: 'WESTGB22' }), { ...added, other_accounts: [] }, 'a BIC without an IBAN stays');
});

test('a wrong or repeated IBAN stays in its fields and is not saved', async () => {
  for (const [iban, bic, message] of [['AT61 1904 3002 3457 3202', '', /not a valid IBAN/], [AT, '', /already in the list/], [GB, 'X', /not a valid BIC/], ['', 'WESTGB22', /Enter an IBAN/]]) {
    const form = open({ ...vendor, iban: AT });
    form.press('Add IBAN');
    Object.assign(form.made.IBAN, { value: iban });
    Object.assign(form.made.BIC, { value: bic });
    form.press('Done');
    await assert.rejects(form.save(), message);
    assert.equal(form.requests.length, 0);
  }
});

test('a new vendor is sent completely', async () => {
  const form = open(undefined);
  form.made['Vendor name'].value = 'Bolt';
  await form.save();
  assert.equal(form.requests[0].method, 'POST');
  assert.equal(form.requests[0].body.name, 'Bolt');
  assert.equal('expected' in form.requests[0].body, false);
});

test('how a vendor is usually paid can be chosen and taken back', async () => {
  for (const [before, after] of [[undefined, 'direct_debit'], ['paid', '']]) {
    const form = open({ ...vendor, usual_payment: before });
    assert.equal(form.made['Usually paid by'].value, before || '');
    form.made['Usually paid by'].value = after;
    await form.save();
    assert.deepEqual(form.requests[0].body, { usual_payment: after, remove_register_source: false, expected: { usual_payment: before || '' } });
  }
});

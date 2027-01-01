const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

const AT = 'AT611904300234573201';
const DE = 'DE89370400440532013000';
const GB = 'GB82WEST12345698765432';

function harness(vendor) {
  const requests = [];
  const confirmations = [];
  const h = (tag, attrs, ...children) => ({
    tag, ...attrs, attrs: attrs || {}, children: children.flat(Infinity).filter((child) => child !== null && child !== undefined),
    replaceChildren(...items) {
      assert.ok(items.every((item) => item !== null && item !== undefined), 'a browser prints null');
      this.children = items;
    },
  });
  const S = { vendors: [{ id: 'v1', name: 'Muster GmbH', ...vendor }] };
  let updates = 0;
  const ctx = vm.createContext({ ...require('./language.cjs'),
    S, h, currentOrg: 'org', toast() {}, paymentSource() {}, fail(error) { throw error; },
    confirmBox(title, body, label, confirm) { confirmations.push({ title, body, label, confirm }); },
    async api(method, path, body) { requests.push({ method, path, body: JSON.parse(JSON.stringify(body)) }); },
  });
  const source = fs.readFileSync('web/app.js', 'utf8');
  vm.runInContext(source.slice(source.indexOf('const plainText ='), source.indexOf('function vendorBankAccountOptions(')), ctx);
  const notice = ctx.vendorUpdateNotice({ id: 'doc', vendor_id: 'v1' }, async (send) => { await send(); updates += 1; });
  const nodes = (node = notice.element) => typeof node === 'object' ? [node, ...node.children.flatMap(nodes)] : [];
  const text = (node = notice.element) => typeof node === 'object' ? node.children.map(text).join('') : String(node);
  return {
    S, requests, confirmations, text, updates: () => updates,
    show: (values, accounts = []) => notice.show(values, accounts, 'org'),
    box: (label) => nodes().find((node) => node.type === 'checkbox' && node['aria-label'] === label),
    tick(label) { const box = this.box(label); box.checked = true; box.onchange(); },
    button: () => nodes().find((node) => text(node) === 'Update vendor' && node.tag === 'button'),
  };
}
const account = (iban, extra = {}) => ({ iban, labeled: true, ...extra });

test('missing details are ticked and one click adds them', async () => {
  const app = harness({ postal_address: 'Hauptstraße 1\n4020 Linz' });
  app.show({ contact_email: 'rechnung@muster.at', postal_address: '4020 Linz, Hauptstr. 1' }, [account(AT, { bic: 'BKAUATWW' })]);
  assert.match(app.text(), /empty → AT61 1904 3002 3457 3201/);
  assert.doesNotMatch(app.text(), /Address/, 'only written in another way');
  assert.equal(app.button().disabled, false);
  await app.button().onclick();
  assert.deepEqual(app.requests, [{ method: 'PATCH', path: '/api/vendors/v1', body: {
    iban: AT, bic: 'BKAUATWW', contact_email: 'rechnung@muster.at', expected: { contact_email: '', iban: '', bic: '', other_accounts: [] },
  } }]);
  assert.equal(app.updates(), 1);
});

test('different details are not ticked, and nothing can be saved without a choice', async () => {
  const app = harness({ contact_email: 'office@muster.at', vat_id: 'ATU11111111' });
  app.show({ contact_email: 'rechnung@muster.at', vat_id: 'ATU 2222 2222' });
  assert.match(app.text(), /Check that Muster GmbH is the right vendor/);
  assert.equal(app.button().disabled, true);
  app.tick('Replace Email');
  await app.button().onclick();
  assert.deepEqual(app.requests[0].body, { contact_email: 'rechnung@muster.at', expected: { contact_email: 'office@muster.at' } });
});

test('another IBAN is added next to the saved one after a second confirmation', async () => {
  const app = harness({ iban: AT, bic: 'BKAUATWW' });
  app.show({}, [account(DE, { bic: 'COBADEFF' })]);
  assert.match(app.text(), /another IBAN than the one saved for Muster GmbH/);
  assert.equal(app.button().disabled, true);
  app.tick('Add IBAN');
  await app.button().onclick();
  assert.equal(app.requests.length, 0);
  const [confirmation] = app.confirmations;
  assert.equal(confirmation.title, 'Add another IBAN?');
  assert.match(confirmation.body.filter(Boolean).map(app.text).join(' '), /AT61 1904 3002 3457 3201.*DE89 3704 0044 0532 0130 00.*Ask the vendor first/);
  await confirmation.confirm();
  assert.deepEqual(app.requests[0].body, {
    other_accounts: [{ iban: DE, bic: 'COBADEFF' }], expected: { iban: AT, bic: 'BKAUATWW', other_accounts: [] } });
});

test('another IBAN can replace the main one', async () => {
  const app = harness({ iban: AT, bic: 'BKAUATWW', other_accounts: [{ iban: GB, bic: '' }] });
  app.show({}, [account(DE)]);
  assert.match(app.text(), /another IBAN than those saved for Muster GmbH/);
  app.tick('Add IBAN');
  app.box('Replace the default IBAN').onchange({ target: { checked: true } });
  await app.button().onclick();
  assert.equal(app.requests.length, 0);
  const [confirmation] = app.confirmations;
  assert.match(confirmation.body.filter(Boolean).map(app.text).join(' '), /AT61 1904 3002 3457 3201.*DE89 3704 0044 0532 0130 00.*Ask the vendor first/);
  await confirmation.confirm();
  assert.deepEqual(app.requests[0].body, { iban: DE, bic: '', expected: { iban: AT, bic: 'BKAUATWW', other_accounts: [{ iban: GB, bic: '' }] } });
});

test('a saved IBAN among several is fine, and the others can be added', async () => {
  const saved = harness({ iban: 'AT61 1904 3002 3457 3201', bic: 'BKAUATWW' });
  saved.show({}, [account(AT), account(DE, { labeled: false })]);
  assert.equal(saved.text(), '', 'the other one can be the customer\'s own');
  saved.show({}, [account(DE), account(AT)]);
  assert.doesNotMatch(saved.text(), /another IBAN than/);
  assert.equal(saved.button().disabled, true);
  saved.S.vendors = [{ ...saved.S.vendors[0], other_accounts: [{ iban: DE, bic: '' }] }];
  saved.show({}, [account(DE), account(AT)]);
  assert.equal(saved.text(), '');
  saved.show({}, [account(DE)]);
  assert.equal(saved.text(), '', 'every saved IBAN counts');

  const app = harness({});
  app.show({}, [account(DE), account(AT)]);
  assert.equal(app.button().disabled, true);
  app.tick('Add IBAN DE89 3704 0044 0532 0130 00');
  app.tick('Add IBAN AT61 1904 3002 3457 3201');
  await app.button().onclick();
  const { iban, other_accounts } = app.requests[0].body;
  assert.deepEqual([iban, other_accounts], [DE, [{ iban: AT, bic: '' }]], 'the first one is the main one');
});

test('an IBAN that can be the customer\'s own is not ticked', () => {
  const app = harness({});
  app.show({}, [{ iban: AT, labeled: false }]);
  assert.equal(app.box('Add IBAN').checked, false);
  assert.match(app.text(), /not your own/);
});

test('a tick only counts for the values that were on screen', () => {
  const app = harness({ contact_email: 'office@muster.at' });
  app.show({ contact_email: 'a@muster.at' }, [account(AT)]);
  app.tick('Replace Email');
  assert.equal(app.box('Add IBAN').checked, true);
  app.show({ contact_email: 'b@muster.at' }, [account(AT), account(DE)]);
  assert.equal(app.box('Replace Email').checked, false);
  assert.equal(app.box('Add IBAN AT61 1904 3002 3457 3201').checked, false);
  assert.equal(app.button().disabled, true);
  app.show({ contact_email: 'b@muster.at' }, [account(AT, { labeled: false })]);
  assert.equal(app.box('Add IBAN').checked, false);
  app.show({ contact_email: 'b@muster.at' }, [account(AT)]);
  app.S.vendors = [{ ...app.S.vendors[0], iban: DE }];
  app.show({ contact_email: 'b@muster.at' }, [account(AT)]);
  assert.equal(app.box('Add IBAN').checked, false);
});

test('nothing is shown without a vendor or a difference, and it disappears after the update', () => {
  const app = harness({ website: 'https://www.muster.at/', bic: '' });
  app.show({ website: 'muster.at', tax_id: '' });
  assert.equal(app.text(), '');
  app.show({ tax_id: '12 345/6789' });
  assert.match(app.text(), /Tax ID/);
  app.S.vendors = [{ ...app.S.vendors[0], tax_id: '123456789' }];
  app.show({ tax_id: '12 345/6789' });
  assert.equal(app.text(), '');
  app.S.vendors = [];
  app.show({ tax_id: '1' });
  assert.equal(app.text(), '');
});

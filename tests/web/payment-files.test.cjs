const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

const source = fs.readFileSync('web/app.js', 'utf8');
const walk = (node) => Array.isArray(node) ? node.flatMap(walk) : node && typeof node === 'object' ? [node, ...node.children.flatMap(walk)] : [];
const text = (tree) => walk(tree).flatMap((node) => node.children.filter((child) => ['string', 'number'].includes(typeof child))).join(' ');
const h = (tag, attrs = {}, ...children) => ({ tag, attrs: attrs || {}, children: children.flat(Infinity) });
const plain = (value) => JSON.parse(JSON.stringify(value));

const row = (id, extra) => ({ id, vendor: `Vendor ${id}`, number: id, date: '2026-12-01', total: 100, currency: 'EUR', due: '2027-01-20', files: [], notes: [], problems: [],
  status: 'unpaid', discount: null, transfer: { payee: `Vendor ${id}`, iban: `IBAN-${id}`, amount: '100.00', reference: null, remittance: id }, ...extra });
const listing = (rows) => ({ accounts: [{ iban: 'OWN', holder: 'Example' }], holder: 'Example', today: '2027-01-02', earliest: '2027-01-04', latest: '2027-04-02', rows, undecided: 0, files: [] });
const DISCOUNT = { amount: '97.00', until: '2027-01-08', text: '3%' };

function harness(rows, reply = async () => ({ id: 'file' })) {
  const modals = [], sent = [], downloads = [], toasts = [];
  const context = vm.createContext({ ...require('./language.cjs'), h, icon: () => null, fmtDate: (day) => day, printIban: (iban) => iban, plainIban: (iban) => iban,
    money: ({ amount }) => String(amount), toast: (message) => toasts.push(message), fail: assert.fail, confirmBox: () => {},
    sel: (value, options, attrs) => h('select', { value, ...attrs }, options.map(([key, label]) => h('option', { value: key }, label))),
    field: (label, input, hint) => h('label', {}, label, input, hint), inp: (value, attrs) => h('input', { value, ...attrs }),
    modal: (title, body, actions) => modals.push({ title, body, actions }),
    api: async (method, path, body) => { sent.push({ method, path, body: plain(body) }); return reply(); } });
  const start = source.indexOf('const PAIN_VERSIONS');
  vm.runInContext(source.slice(start, source.indexOf('/** Shows the totals that the PDFs', start)) + '\nthis.draw = paymentsView; this.plain = isPlain;', context);
  context.downloadPaymentFile = async (file) => downloads.push(file.id);
  const view = { chosen: new Set(), full: new Set(), account: 'OWN', day: '2027-01-04', problem: '' };
  const data = listing(rows);
  const draw = () => context.draw(data, view, { redraw: () => {}, reload: async () => {} });
  const find = (label) => walk(draw()).find((node) => node.attrs['aria-label'] === label);
  const button = (label) => walk(draw()).find((node) => node.tag === 'button' && text(node) === label);
  return { view, data, draw, find, button, modals, sent, downloads, toasts };
}

test('"Choose all" leaves out what needs a look', () => {
  const page = harness([row('a'), row('b', { files: [{ id: 'f', created_on: '2026-12-30' }] }), row('c', { notes: [{ text: 'Check it.', check: true }] }),
    row('d', { notes: [{ text: 'Only to know.', check: false }] }), row('e', { problems: ['The IBAN is missing.'], transfer: undefined })]);
  page.find('Choose all without an open question').attrs.onchange({ target: { checked: true } });
  assert.deepEqual([...page.view.chosen], ['a', 'd']);
  const shown = text(page.draw());
  assert.match(shown, /2 invoices, 200\.00 EUR/);
  assert.match(shown, /In a file from 2026-12-30/);
  assert.match(shown, /Left out.*Vendor e e.*The IBAN is missing\./);
  assert.equal(page.find('Pay Vendor e e'), undefined);
});

test('the cash discount counts until its last day, unless the person refuses it', () => {
  const page = harness([row('a', { discount: DISCOUNT })]);
  page.view.chosen.add('a');
  assert.match(text(page.draw()), /1 invoice, 97\.00 EUR 3\.00 EUR less with cash discounts/);
  assert.doesNotMatch(text(page.draw()), /after the last day/);
  page.view.day = '2027-01-08';
  assert.match(text(page.draw()), /after the last day of the discount.*1 invoice, 97\.00 EUR/);
  page.find('Amount for Vendor a a').attrs.onchange({ target: { value: 'full' } });
  assert.match(text(page.draw()), /1 invoice, 100\.00 EUR/);
  page.view.full.clear();
  page.view.day = '2027-01-11';
  assert.match(text(page.draw()), /before the execution date.*1 invoice, 100\.00 EUR/);
  assert.equal(page.find('Amount for Vendor a a'), undefined);
});

test('the file has what the person saw, and a check has to be confirmed', async () => {
  const page = harness([row('a', { discount: DISCOUNT }), row('b', { files: [{ id: 'f', created_on: '2026-12-30' }], notes: [{ text: 'Check it.', check: true }, { text: 'Info.', check: false }] })]);
  assert.equal(page.button('Create file').attrs.disabled, true);
  page.view.chosen.add('a').add('b');
  page.button('Create file').attrs.onclick();
  page.view.day = '2027-01-11';
  page.view.account = 'OTHER';
  const [dialog] = page.modals;
  assert.match(text(dialog.body), /From OWN on 2027-01-04.*2 invoices, 197\.00 EUR.*already in the file from 2026-12-30/s);
  assert.equal(dialog.actions[0].confirm.attrs.type, 'checkbox');
  await dialog.actions[0].onclick(assert.fail);
  assert.deepEqual(page.sent, [{ method: 'POST', path: '/api/payment-files', body: { account: 'OWN', execute_on: '2027-01-04', items: [
    { document: 'a', iban: 'IBAN-a', payee: 'Vendor a', amount: '97.00', discount: true, files: [], checked: [] },
    { document: 'b', iban: 'IBAN-b', payee: 'Vendor b', amount: '100.00', discount: false, files: ['f'], checked: ['Check it.'] }] } }]);
  assert.deepEqual([page.downloads, page.view.chosen.size, page.toasts.length], [['file'], 0, 1]);
});

test('a refused file shows the reason on the page and keeps the choice', async () => {
  const page = harness([row('a')], async () => { throw new Error('An invoice changed'); });
  page.view.chosen.add('a');
  page.button('Create file').attrs.onclick();
  assert.equal(page.modals[0].actions[0].confirm, null);
  let closed = 0;
  await page.modals[0].actions[0].onclick(() => { closed += 1; });
  assert.deepEqual([closed, page.downloads.length, page.view.chosen.size], [1, 0, 1]);
  assert.match(text(page.draw()), /An invoice changed/);
});

test('without an account there is no file', () => {
  const page = harness([row('a')]);
  page.data.accounts = [];
  page.view.account = '';
  page.view.chosen.add('a');
  assert.match(text(page.draw()), /Add the bank account that pays first/);
  assert.equal(page.button('Create file').attrs.disabled, true);
});

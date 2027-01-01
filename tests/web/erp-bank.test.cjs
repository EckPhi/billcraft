const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

const walk = (node) => Array.isArray(node) ? node.flatMap(walk) : node && typeof node === 'object' ? [node, ...node.children.flatMap(walk)] : [];
const copy = (value) => value === undefined ? undefined : JSON.parse(JSON.stringify(value));
const settle = async () => { for (let round = 0; round < 6; round++) await new Promise(setImmediate); };
const source = fs.readFileSync('web/app.js', 'utf8');

function harness(answer = () => null) {
  const calls = [], confirms = [], modals = [];
  const h = (tag, attrs = {}, ...children) => ({
    tag, attrs: attrs || {}, value: attrs?.value ?? '', isConnected: true, children: children.flat(Infinity),
    replaceChildren(...nodes) { this.children = nodes.flat(Infinity); }, addEventListener() {},
    get textContent() { return this.children.join(''); }, set textContent(value) { this.children = [value]; },
  });
  const context = vm.createContext({ ...require('./language.cjs'),
    h, S: { ui: {} }, currentOrg: 'org', location: {}, document: { querySelectorAll: () => [] }, TYPE_LABELS: {}, fmtDate: (value) => value,
    inp: (value, attrs) => h('input', { value, ...attrs }), sel: (value, options, attrs) => h('select', { value, ...attrs }), field: (label, input) => h('div', {}, label, input),
    queueMicrotask, setTimeout: () => 0, clearTimeout() {}, fail(error) { throw error; },
    confirmBox: (title, text, label, action) => confirms.push({ title, text, action }),
    modal: (title, body, actions) => { modals.push({ title, body, actions }); return () => {}; },
    api: async (method, path, body) => { calls.push({ method, path, body: copy(body) }); return copy(answer(method, path, body)); },
  });
  vm.runInContext(source.slice(source.indexOf('const ERP_OPERATIONS ='), source.indexOf('function backupSettings()')), context);
  const text = (tree) => walk(tree).flatMap((node) => node.children.filter((child) => typeof child === 'string')).join(' ');
  const button = (tree, label) => walk(tree).find((node) => node.tag === 'button' && node.children.includes(label));
  const labelled = (tree, label) => walk(tree).find((node) => node.attrs['aria-label'] === label);
  return { context, calls, confirms, modals, text, button, labelled };
}

const eur = (amount) => ({ amount, currency: 'EUR', scale: 2 });
const payment = (extra) => ({ status: 'unpaid', doubt: null, total: eur('100.00'), credited: eur('0.00'), paid: eur('0.00'), remaining: eur('100.00'), pending: null,
  covered_through: '2026-12-20', observed_at: 1, payments: [], ...extra });
const row = (extra) => ({ account: 'Giro', transaction: 't1', allocation: 'a1', booking_date: '2026-12-02', value_date: null, bank_amount: eur('-60.00'), invoice_amount: null,
  standing: 'confirmed', provider_status: 'Reconciled', url: null, ...extra });
const account = (extra) => ({ id: 'a', label: 'Giro', detail: null, start: '2026-11-01', months: [], refreshed_at: 1, observed_at: 1, pending: 0, stale: false, problem: null, covered_through: null, confirmations: [], ...extra });
const overview = (extra) => ({ revision: 'r1', enabled: true, supported: true, accounts: [account()], ...extra });
const entry = (extra) => ({ account: 'a', transaction: 't1', booking_date: '2026-12-02', value_date: null, amount: eur('-4.90'), incoming: false, counterparty: 'Bank',
  description: null, url: null, matching: 'unmatched', allocated: eur('0.00'), invoices: [], ...extra });

test('every state that the server can report has a label', () => {
  const app = harness();
  const rust = ['src/financial/bank.rs', 'src/financial/bank/status.rs'].map((file) => fs.readFileSync(file, 'utf8')).join('\n');
  const snake = (name) => name.replace(/(?!^)([A-Z])/g, '_$1').toLowerCase();
  const variants = (name) => [...rust.slice(rust.indexOf(`enum ${name} {`)).split('\n}')[0].matchAll(/^    ([A-Z]\w+),/gm)].map((match) => snake(match[1]));
  const keys = (name) => copy(vm.runInContext(`Object.keys(${name})`, app.context)).sort();
  for (const [type, labels, count] of [['Status', 'ERP_PAYMENT_STATUS', 10], ['Doubt', 'ERP_PAYMENT_DOUBT', 11], ['Standing', 'ERP_PAYMENT_STANDING', 6], ['Matching', 'ERP_BOOKING_STATUS', 7]]) {
    assert.equal(variants(type).length, count, type);
    assert.deepEqual(variants(type).sort(), keys(labels), type);
  }
});

test('a payment shows bookings, and keeps unconfirmed payments apart', () => {
  const app = harness();
  const text = (view) => app.text(app.context.erpPaymentContent(view));
  const partial = text(payment({ status: 'partial', paid: eur('60.00'), pending: eur('40.00'), payments: [row()] }));
  assert.match(partial, /Partly paid.*60\.00 EUR of 100\.00 EUR confirmed by the bank.*The ERP counts 40\.00 EUR as settled, but no booking confirms a payment.*Confirmed.*Booked 2026-12-02 · -60\.00 EUR · Giro/);
  assert.doesNotMatch(partial, /value date/);
  assert.match(text(payment()), /Unpaid.*No payment up to 2026-12-20/);
  const unconfirmed = text(payment({ status: 'unknown', doubt: 'unconfirmed', pending: eur('100.00') }));
  assert.match(unconfirmed, /Unknown.*Check it before you pay.*The ERP counts 100\.00 EUR as settled, but no booking confirms a payment/);
  assert.doesNotMatch(unconfirmed, /Unpaid|No payment up to/);
  assert.match(text(payment({ status: 'unknown', doubt: 'not_linked', total: null, credited: null, paid: null })), /Unknown.*no ERP record/);
});

test('a payment status without the open amount says what is not known', () => {
  const app = harness();
  const text = (extra) => app.text(app.context.erpPaymentContent(payment({ credited: null, remaining: null, payments: [row()], ...extra })));
  assert.match(text({ status: 'partial', paid: eur('98.00') }), /Partly paid.*98\.00 EUR of 100\.00 EUR confirmed by the bank.*did not report the open amount.*discount.*or still open/);
  assert.match(text({ status: 'paid', paid: eur('100.00') }), /Paid.*did not report the open amount.*credit note/);
  assert.doesNotMatch(text({ status: 'unknown', doubt: 'no_amounts' }), /credit note|discount/);
  const contradiction = text({ status: 'unknown', doubt: 'mismatch', paid: null });
  assert.match(contradiction, /contradict each other/);
  assert.doesNotMatch(contradiction, /open amount/);
  assert.doesNotMatch(app.text(app.context.erpPaymentContent(payment({ status: 'paid', paid: eur('100.00') }))), /did not report/);
});

test('a credit note shows refunds, and what is assigned to invoices', () => {
  const app = harness();
  const text = (extra) => app.text(app.context.erpPaymentContent(payment({ kind: 'credit_note', ...extra })));
  const open = text({ status: 'open', credited: eur('30.00'), remaining: eur('70.00') });
  assert.match(open, /Refund open.*0\.00 EUR of 100\.00 EUR refunded.*Assigned to invoices: 30\.00 EUR.*Still to come: 70\.00 EUR.*No refund up to 2026-12-20/);
  const part = text({ status: 'partly_refunded', paid: eur('60.00'), remaining: eur('40.00'), payments: [row({ bank_amount: eur('60.00') })] });
  assert.match(part, /Partly refunded.*Still to come: 40\.00 EUR.*Confirmed.*Booked 2026-12-02 · 60\.00 EUR · Giro/);
  assert.match(text({ status: 'unknown', doubt: 'credit_note', paid: null, credited: null, remaining: null }), /Unknown.*nothing is known about a refund.*update/);
  assert.match(text({ status: 'unknown', doubt: 'not_posted', paid: null }), /The credit note is not posted/);
  assert.match(text({ status: 'unknown', doubt: 'stale' }), /The bank data is not recent/);
  for (const status of ['open', 'partly_refunded', 'refunded', 'assigned']) assert.doesNotMatch(text({ status }), /[Pp]aid|payment/);
});

test('a booking names the kind of its record', async () => {
  const invoices = [{ kind: 'credit_note', record: 'R1', document: 'd', vendor: 'Acme', invoice_number: 'GS-7' }, { kind: 'credit_note', record: 'R2', document: null }];
  const app = harness((method, path) => path.includes('/entries') ? [entry({ incoming: true, matching: 'matched', invoices })] : overview());
  const page = app.context.erpBank();
  await settle();
  assert.match(app.text(page), /Credit note: Acme GS-7.*ERP credit note R2, which is not in BillCraft/);
});

test('the bookings of the current month are shown without asking for a decision', async () => {
  const entries = [entry(), entry({ transaction: 't2', counterparty: 'Tenant', incoming: true, amount: eur('850.00') })];
  const app = harness((method, path) => path.includes('/entries') ? entries : overview());
  const page = app.context.erpBank();
  await settle();
  assert.match(app.text(page), /Giro.*Up to date.*Completeness not proven.*Bank.*Not matched.*Tenant.*Incoming.*Not matched/);
  assert.equal(walk(page).filter((node) => node.attrs.class === 'badge ' && node.children.includes('Not matched')).length, 2);
  for (const label of ['No invoice needed', 'Needs a decision', 'Remove reason']) assert.equal(app.button(page, label), undefined, label);
  const now = new Date(), month = `${now.getFullYear()}-${String(now.getMonth() + 1).padStart(2, '0')}`;
  const requested = () => app.calls.filter((call) => call.path.includes('/entries')).at(-1).path;
  assert.equal(requested(), `/api/erp-bank/entries?month=${month}-01`);
  const input = app.labelled(page, 'Booking month');
  input.value = '2026-11';
  await input.attrs.onchange();
  assert.equal(requested(), '/api/erp-bank/entries?month=2026-11-01');
  // A browser lets people clear the field.
  input.value = '';
  await input.attrs.onchange();
  assert.equal(requested(), `/api/erp-bank/entries?month=${month}-01`);
  app.button(page, 'Remove').attrs.onclick();
  assert.doesNotMatch(app.confirms[0].text, /reason/);
});

test('only bookings of the chosen month are visible', async () => {
  let reply = () => [entry({ counterparty: 'Current' })];
  const app = harness((method, path) => path.includes('/entries') ? reply() : overview());
  const page = app.context.erpBank();
  await settle();
  const input = app.labelled(page, 'Booking month');
  const requests = () => app.calls.filter((call) => call.path.includes('/entries')).length;
  const choose = (value) => { input.value = value; return input.attrs.onchange(); };
  assert.equal(input.attrs.placeholder, 'YYYY-MM');
  // Some browsers show a text field, which accepts anything.
  for (const value of ['11/2026', '2026-13', '2026-1']) {
    const before = requests();
    await choose(value);
    assert.equal(requests(), before, value);
    assert.match(app.text(page), /Enter the month as YYYY-MM/);
    assert.doesNotMatch(app.text(page), /Current/);
  }
  await choose('2026-11');
  assert.match(app.text(page), /Current/);
  assert.doesNotMatch(app.text(page), /Enter the month/);
  const loading = choose('2026-10');
  assert.doesNotMatch(app.text(page), /Current/);
  await loading;
  reply = () => { throw new Error('offline'); };
  await choose('2026-09');
  assert.doesNotMatch(app.text(page), /Current/);
  assert.match(app.text(page), /offline/);
  reply = () => [];
  await choose('2026-08');
  assert.match(app.text(page), /No bookings in this month/);
  assert.doesNotMatch(app.text(page), /offline/);
});

test('a refresh does not touch a month that is being typed', async () => {
  let version = 1;
  const app = harness((method, path) => path.includes('/entries') ? [entry()] : overview({ accounts: [account({ refreshed_at: version })] }));
  let refresh;
  app.context.setTimeout = (action) => { refresh = action; return 1; };
  const page = app.context.erpBank();
  await settle();
  const input = app.labelled(page, 'Booking month');
  await (input.value = '2026-11', input.attrs.onchange());
  input.value = '';
  version = 2;
  await refresh();
  assert.equal(input.value, '');
  assert.equal(app.calls.at(-1).path, '/api/erp-bank/entries?month=2026-11-01');
});

test('a period is confirmed with a note, and accounts are removed only after a confirmation', async () => {
  const app = harness((method, path) => path.includes('/entries') ? [] : overview());
  const page = app.context.erpBank();
  await settle();
  app.button(page, 'Confirm period').attrs.onclick();
  const { body, actions } = app.modals[0];
  assert.match(app.text(body), /never marks an invoice as paid/);
  app.labelled(body, 'Complete through').value = '2026-11-30';
  app.labelled(body, 'How you checked it').value = 'Statement 11';
  await actions[0].onclick();
  assert.deepEqual(app.calls.find((call) => call.method === 'POST'), { method: 'POST', path: '/api/erp-bank/confirmations',
    body: { revision: 'r1', account: 'a', from: '2026-11-01', through: '2026-11-30', note: 'Statement 11' } });
  app.button(page, 'Remove').attrs.onclick();
  assert.equal(app.calls.some((call) => call.path.endsWith('/accounts')), false);
  await app.confirms[0].action();
  assert.deepEqual(app.calls.find((call) => call.path.endsWith('/accounts')).body, { revision: 'r1', account: 'a', start: null });
});

test('an account with outdated bank data shows how old the data is', async () => {
  const load = async (extra) => {
    const app = harness((method, path) => path.includes('/entries') ? [] : overview({ accounts: [account(extra)] }));
    const page = app.context.erpBank();
    await settle();
    return app.text(page);
  };
  assert.match(await load({ stale: true }), /Not up to date.*All months read since.*Bank data from/);
  assert.doesNotMatch(await load(), /Bank data from/);
});

test('an adapter without bank operations offers no accounts', async () => {
  const app = harness(() => overview({ supported: false, accounts: [] }));
  const page = app.context.erpBank();
  await settle();
  assert.match(app.text(page), /adapter cannot read bookings/);
  assert.equal(app.button(page, 'Add bank account'), undefined);
});

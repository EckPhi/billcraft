const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

const source = fs.readFileSync('web/app.js', 'utf8');
const walk = (node) => Array.isArray(node) ? node.flatMap(walk) : node && typeof node === 'object' ? [node, ...node.children.flatMap(walk)] : [];
const text = (tree) => walk(tree).flatMap((node) => node.children.filter((child) => typeof child === 'string')).join(' ');
const button = (tree, label) => walk(tree).find((node) => node.children.includes(label));

function harness() {
  const opened = [], modals = [];
  const h = (tag, attrs = {}, ...children) => ({ tag, attrs: attrs || {}, value: attrs?.value ?? '', children: children.flat(Infinity).map((child) => typeof child === 'number' ? String(child) : child) });
  const context = vm.createContext({ ...require('./language.cjs'),
    ...require('./roles.cjs'),
    h, S: { ui: {}, destinations: [{ id: 'adviser' }] }, icon: () => null, inp: (value, attrs) => h('input', { value, ...attrs }), field: (label, input) => h('div', {}, label, input),
    sel: (value, options, attrs) => h('select', { value, options, ...attrs }), fmtDate: (value) => value, fmtTime: (value) => value,
    exactMoney: (m) => `${m.amount} ${m.currency}`, goToInvoices: (filters) => opened.push(filters), bookingDialog: (dest, month) => opened.push([dest.id, month]),
    ERP_PAYMENT_DOUBT: { not_posted: 'The invoice is not posted in the ERP.' }, modal: (title, body, actions) => modals.push({ title, body, actions }),
  });
  vm.runInContext(source.slice(source.indexOf('const ISSUE_KINDS ='), source.indexOf('function collectPage()')), context);
  return { context, opened, modals };
}

const eur = (amount) => ({ amount, currency: 'EUR', scale: 2 });
const issue = (extra) => ({ id: 'overdue:a', kind: 'overdue', facts: 'f1', detail: 'Unpaid', document: 'a', vendor: 'Acme', invoice_number: 'A-1', invoice_date: '2026-11-01', destination: null,
  integration: null, tags: [{ id: 't1', name: 'House 1' }], months: [], amount: eur('100.00'), due: '2026-12-01', doubt: null, url: null, decisions: [], state: 'open', ...extra });
const data = (issues, extra) => ({ issues, totals: [], payments: { settled: 1, open: 1, unknown: 2, not_in_erp: 3 }, overdue_after_days: 0, bank_data_old: false, ...extra });
const view = (extra) => ({ kind: '', tag: '', month: '', show: 'open', ...extra });
const actions = { redraw() {}, decide() {} };

test('every kind that the server can report has a label', () => {
  const app = harness();
  const rust = fs.readFileSync('src/attention.rs', 'utf8');
  const names = [...rust.slice(rust.indexOf('enum Kind {')).split('\n}')[0].matchAll(/^    ([A-Z]\w+),/gm)].map((match) => match[1].replace(/(?!^)([A-Z])/g, '_$1').toLowerCase());
  assert.deepEqual(names.sort(), Array.from(vm.runInContext('Object.keys(ISSUE_KINDS)', app.context)).sort());
});

test('a missing invoice leads to the vendor, but only for people who can edit it', () => {
  const { context } = harness();
  const edited = [];
  context.S.vendors = [{ id: 'v', name: 'Acme' }];
  context.vendorForm = ({ vendor }) => edited.push(vendor.id);
  const missing = (extra) => context.issueRow(issue({ kind: 'missing_invoice', document: null, vendor_id: 'v', invoice_number: '', invoice_date: '',
    amount: null, due: null, detail: 'The monthly invoice did not arrive', ...extra }), actions.decide);
  assert.match(text(missing()), /Acme.*The monthly invoice did not arrive/);
  button(missing(), 'Edit vendor').attrs.onclick();
  assert.deepEqual(edited, ['v']);
  assert.equal(button(missing({ vendor_id: 'gone' }), 'Edit vendor'), undefined);
  context.can = () => false;
  assert.equal(button(missing(), 'Edit vendor'), undefined);
});

test('a payment reminder names its email and payment, and a person can correct it', async () => {
  const { context } = harness();
  const answers = [];
  let reloads = 0;
  context.fail = (error) => { throw error; };
  context.answerReminder = async (id, answer) => { answers.push([id, { ...answer }]); };
  context.chooseReminderInvoices = (reminder) => answers.push(['choose', reminder.id]);
  const reminder = { id: 'r1', document: 'p1', certainty: 'certain', invoices: [{ id: 'a', number: 'A-1' }], subject: 'Mahnung' };
  const row = (extra) => context.issueRow(issue({ id: 'payment_reminder:r1', kind: 'payment_reminder', amount: null, due: '2026-12-15', detail: 'On 2026-12-01 the vendor sent a payment reminder',
    payment: 'It was paid on 2026-11-30 according to the ERP', reminder: { ...reminder, ...extra } }), actions.decide, async () => { reloads += 1; });
  assert.match(text(row()), /Acme.*sent a payment reminder.*It was paid on.*Email: Mahnung.*pay by 2026-12-15/);
  assert.equal(button(row(), 'Open reminder').attrs.href, '/api/documents/p1/pdf');
  assert.ok(!button(row(), 'It is a payment reminder'));
  button(row(), 'Change invoices…').attrs.onclick();
  await button(row({ certainty: 'question' }), 'It is a payment reminder').attrs.onclick();
  await button(row(), 'Not a payment reminder').attrs.onclick();
  assert.deepEqual(answers, [['choose', 'r1'], ['r1', { is_reminder: true }], ['r1', { is_reminder: false }]]);
  assert.equal(reloads, 2);
  assert.ok(button(row({ invoices: [], document: null }), 'Choose invoice…'));
  assert.ok(!button(row({ document: null }), 'Open reminder'));
});

test('a key that expires leads to the page of its plugin', () => {
  const { context } = harness();
  context.pluginSetupPath = (id) => '#/settings/plugin/' + id;
  const key = () => context.issueRow(issue({ kind: 'erp_key', document: null, plugin: ['erp', 'odoo-community'], amount: null, due: null, detail: 'The key for Odoo expires on 2027-01-20' }), actions.decide);
  assert.match(text(key()), /The key for Odoo expires/);
  assert.equal(button(key(), 'Open ERP connection').attrs.href, '#/settings/plugin/odoo-community');
});

test('unknown payments are never shown as paid or unpaid', () => {
  const { context } = harness();
  const doubt = issue({ id: 'payment_unknown:a', kind: 'payment_unknown', detail: 'x', amount: null, doubt: 'not_posted' });
  const page = text(context.issueList(data([doubt], { bank_data_old: true }), view(), actions));
  assert.match(page, /1 invoice is paid, 1 open, and 2 unknown/);
  assert.match(page, /3 invoices have no ERP record, so nothing is known/);
  assert.match(page, /The bank data is not recent/);
  assert.match(page, /The invoice is not posted in the ERP/);
  assert.match(text(context.issueList(data([], { payments: null }), view(), actions)), /Payments are unknown.*Nothing needs your attention/);
});

test('filters combine, and a value that no longer exists is dropped', () => {
  const { context } = harness();
  const issues = [issue(), issue({ id: 'b', kind: 'partly_paid', vendor: 'Beta', months: ['2026-11'], tags: [] }), issue({ id: 'c', vendor: 'Gamma', state: 'ignored' })];
  const shown = (extra) => ['Acme', 'Beta', 'Gamma'].filter((name) => text(context.issueList(data(issues), view(extra), actions)).includes(name));
  assert.deepEqual(shown({}), ['Acme', 'Beta']);
  assert.deepEqual(shown({ show: '' }), ['Acme', 'Beta', 'Gamma']);
  assert.deepEqual(shown({ kind: 'overdue' }), ['Acme']);
  assert.deepEqual(shown({ month: '2026-11' }), ['Beta']);
  assert.deepEqual(shown({ tag: 't1', month: '2026-11' }), []);
  assert.deepEqual(shown({ tag: 'gone' }), ['Acme', 'Beta']);
});

test('ignoring needs a reason, and links lead to the cause', async () => {
  const { context, modals, opened } = harness();
  const decided = [];
  const decide = (...args) => decided.push(args.slice(1));
  const row = context.issueRow(issue(), decide);
  button(row, 'Open invoice').attrs.onclick();
  assert.equal(opened[0].search, 'A-1');
  button(row, 'Ignore…').attrs.onclick();
  await assert.rejects(modals[0].actions[0].onclick(), /Say why/);
  walk(modals[0].body).find((node) => node.tag === 'input').value = ' Paid in cash ';
  await modals[0].actions[0].onclick();
  assert.deepEqual(decided, [['ignored', 'Paid in cash']]);
  button(context.issueRow(issue({ kind: 'monthly_export', document: null, destination: 'adviser', months: ['2026-11'] }), decide), 'Open month').attrs.onclick();
  assert.deepEqual(Array.from(opened[1]), ['adviser', '2026-11']);
  context.pluginSearchPath = (type, id) => `#/settings/plugins/${type}/${id}`;
  const missing = context.issueRow(issue({ kind: 'plugin_missing', document: null, detail: 'The collector shop is not installed', plugin: ['collector', 'shop'] }), decide);
  assert.equal(button(missing, 'Find plugin').attrs.href, '#/settings/plugins/collector/shop');
  const changed = context.issueRow(issue({ decisions: [{ action: 'ignored', reason: 'x', at: 'Monday', applies: false }] }), decide);
  assert.match(text(changed), /Open again, because something changed since Monday/);
});

test('totals are filled in from the PDFs only for ticked invoices', async () => {
  const { context, modals } = harness();
  const sent = [], toasts = [], failed = [];
  const row = (extra) => ({ id: 'a', vendor: 'Shop', number: 'R-1', date: '2026-11-12', type: 'invoice', total: '11.9', currency: 'EUR',
    evidence: { page: 1, quote: 'Invoice total   €11.90' }, ocr: false, problem: null, ...extra });
  const rows = [row(), row({ id: 'b', number: 'R-2', total: null, currency: null, evidence: null, problem: 'The PDF shows no clear total' }), row({ id: 'c', number: 'R-3' })];
  Object.assign(context, { currentOrg: 'o', fail: (error) => failed.push(error), toast: (message) => toasts.push(message), reload: async () => {}, paymentSource() {},
    api: async (method, path, body) => method === 'GET' ? { rows, count: 3 } : (sent.push(body), { saved: body.totals.length }) });
  let refreshed = 0;
  await context.fillTotals(async () => { refreshed += 1; });
  const [dialog] = modals;
  const find = (label) => walk(dialog.body).find((node) => node.attrs['aria-label'] === label);
  const tick = (number) => find(`Save the total of Shop ${number}`);
  for (const number of ['R-1', 'R-2', 'R-3']) tick(number).checked = tick(number).attrs.checked;
  assert.deepEqual(['R-1', 'R-2', 'R-3'].map((number) => tick(number).checked), [true, false, true]);
  assert.match(text(dialog.body), /The PDF shows no clear total/);
  assert.match(text(dialog.body), /Invoice total €11\.90/);
  tick('R-3').checked = false;
  tick('R-2').checked = true;
  await assert.rejects(dialog.actions[0].onclick(), /Shop R-2 needs a total/);
  find('Total of Shop R-2').value = '5,5';
  find('Currency of Shop R-2').value = 'eur';
  find('Currency of Shop R-2').attrs.oninput();
  assert.equal(tick('R-2').checked, true);
  await dialog.actions[0].onclick();
  assert.deepEqual(JSON.parse(JSON.stringify(sent)), [{ totals: [{ id: 'a', total: '11.90', currency: 'EUR' }, { id: 'b', total: '5.5', currency: 'EUR' }] }]);
  assert.deepEqual([toasts, refreshed, failed], [['2 totals saved'], 1, []]);
  const group = (can) => { context.can = can; return button(context.issueList(data([issue({ kind: 'missing_total', amount: null, due: null })]), view(), actions), 'Fill in totals'); };
  assert.ok(group(() => true));
  assert.equal(group(() => false), undefined);
});

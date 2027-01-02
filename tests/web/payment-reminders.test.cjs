// The payment reminders that an invoice shows, and the choice of their invoices.
const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

const source = fs.readFileSync('web/app.js', 'utf8');
const walk = (node) => Array.isArray(node) ? node.flatMap(walk) : node && typeof node === 'object' ? [node, ...node.children.flatMap(walk)] : [];
const text = (tree) => walk(tree).flatMap((node) => node.children.filter((child) => typeof child === 'string')).join(' ');
const button = (tree, label) => walk(tree).find((node) => node.children.includes(label));
const settled = () => new Promise((resolve) => setImmediate(resolve));
const invoice = (id) => ({ id, number: id.toUpperCase(), vendor: 'Acme', date: '2026-11-01' });
const reminder = (extra) => ({ id: 'r1', document: null, certainty: 'certain', invoices: [invoice('a')], missing: [], from: 'Acme', subject: 'Mahnung', date: '2026-12-01', ...extra });

function harness(answers) {
  const calls = [], modals = [];
  const h = (tag, attrs = {}, ...children) => ({ tag, attrs: attrs || {}, value: attrs?.value ?? '', hidden: attrs?.hidden, isConnected: true, children: children.flat(Infinity),
    replaceChildren(...nodes) { assert.ok(!nodes.includes(null), 'A browser prints null as text'); this.children = nodes.flat(Infinity); } });
  const context = vm.createContext({ ...require('./language.cjs'), ...require('./roles.cjs'), h, S: {}, currentOrg: 'org', queueMicrotask, toast() {},
    inp: (value, attrs) => h('input', { ...attrs, value }), field: (label, input) => h('div', {}, label, input), fmtDate: (value) => value, money: () => '',
    exactMoney: (m) => `${m.amount} ${m.currency}`, modal: (title, body, buttons) => modals.push({ body, buttons }),
    api: async (method, path, body) => { calls.push({ method, path, body }); return method === 'GET' ? answers(path) : null; } });
  const cut = (from, to) => source.slice(source.indexOf(from), source.indexOf(to, source.indexOf(from)));
  vm.runInContext(`${cut('const REMINDER_LEVELS', '/** Whether a PDF from an email')}\n${cut('async function answerReminder(', '\nfunction creditLinksLine(')}`, context);
  return { context, calls, modals };
}

test('an invoice shows its reminders with what could be read', async () => {
  const about = [reminder({ document: 'p1', level: 'second', fee: '5.00', currency: 'EUR', deadline: '2026-12-15' }), reminder({ id: 'r2', certainty: 'question' })];
  const { context } = harness(() => ({ own: null, about }));
  const line = context.remindersLine('a');
  await settled();
  assert.equal(line.hidden, false);
  assert.match(text(line), /Second reminder · Fee 5.00 EUR · pay by 2026-12-15.*Payment reminder of 2026-12-01.*Maybe a payment reminder of 2026-12-01/);
  assert.equal(button(line, 'Open PDF').attrs.href, '/api/documents/p1/pdf');
});

test('a reminder says which invoices it is about, and nothing shows without one', async () => {
  const { context } = harness((path) => path.includes('/p1/') ? { own: reminder({ missing: ['B-2'] }), about: [] } : { own: null, about: [] });
  const own = context.remindersLine('p1'), none = context.remindersLine('a');
  await settled();
  assert.match(text(own), /About A.*BillCraft does not have B-2/);
  assert.equal(none.hidden, true);
});

test('ticked invoices stay visible and are saved together', async () => {
  const { context, calls, modals } = harness((path) => path.endsWith('search=') ? [invoice('a'), invoice('b')] : []);
  let saved = 0;
  context.chooseReminderInvoices(reminder(), async () => { saved += 1; });
  await settled();
  const boxes = () => walk(modals[0].body).filter((node) => node.attrs.type === 'checkbox');
  assert.deepEqual(Array.from(boxes(), (box) => box.attrs.checked), [true, false]);
  boxes()[1].attrs.onchange({ target: { checked: true } });
  const search = walk(modals[0].body).find((node) => node.attrs.type === 'search');
  search.value = 'nothing';
  await search.attrs.oninput();
  assert.equal(boxes().length, 2);
  await modals[0].buttons[0].onclick();
  assert.deepEqual([...calls.at(-1).body.invoices], ['a', 'b']);
  assert.equal(calls.at(-1).path, '/api/payment-reminders/r1');
  assert.equal(saved, 1);
});

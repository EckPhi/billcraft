const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

const OFFER = {
  invoices: [{ number: '3', date: '2026-12-01', total: 5, currency: 'EUR' }],
  new_ibans: ['DE89370400440532013000', 'AT611904300234573201'], payment: 'transfer', destinations: ['Archive'], erp: true,
};

function harness(vendor) {
  const calls = [], toasts = [], modals = [];
  const h = (tag, attrs = {}, ...children) => ({ tag, ...attrs, children: children.flat(Infinity).filter((child) => child != null) });
  const context = vm.createContext({ ...require('./roles.cjs'), ...require('./language.cjs'),
    currentOrg: 'org1', S: { vendors: [vendor] }, PAYMENT_METHODS: { transfer: 'Bank transfer' },
    h, money: ({ amount, currency }) => `${amount} ${currency}`, fmtDate: (date) => date,
    serverText: (text) => text, vendorIbans: () => [],
    modal: (title, body, actions) => modals.push({ title, body, actions }),
    api: async (method, path, body) => {
      calls.push({ method, path, body: body && JSON.parse(JSON.stringify(body)) });
      return method === 'GET' ? OFFER : { accepted: 1, held: 2 };
    },
    reload: async () => {}, render: () => {}, toast: (text) => toasts.push(text), fail: (error) => { throw error; },
  });
  const source = fs.readFileSync('web/app.js', 'utf8');
  vm.runInContext(source.slice(source.indexOf('function autoAcceptHold('), source.indexOf('/** After a person corrected an invoice that nobody')), context);
  const find = (node, wanted) => [node].flat(Infinity).flatMap((item) => !item?.children ? [] : [...(wanted(item) ? [item] : []), ...find(item.children, wanted)]);
  return { calls, toasts, modals, context, find };
}

const acme = { id: 'acme', name: 'Acme', auto_accept_offer: true, iban: '', other_accounts: [] };

test('only ticked IBANs are saved when the offer is turned on', async () => {
  const app = harness(acme);
  const buttons = app.find(app.context.autoAcceptOffer(), (node) => node.tag === 'button');
  await buttons[0].onclick();
  const [dialog] = app.modals;
  const ticks = app.find(dialog.body, (node) => node.type === 'checkbox');
  assert.deepEqual(ticks.map((tick) => Boolean(tick.checked)), [false, false], 'A person compares them first');
  assert.match(JSON.stringify(dialog.body), /Archive, ERP \(as a draft\)/);
  ticks[1].checked = true;
  await dialog.actions[0].onclick();
  const { path, body } = app.calls.at(-1);
  assert.equal(path, '/api/vendors/acme');
  assert.deepEqual(body, {
    acceptance: 'auto_accepted', usual_payment: 'transfer',
    other_accounts: [{ iban: 'AT611904300234573201', bic: '' }],
    expected: { acceptance: 'manual_review', iban: '', other_accounts: [] },
  });
  assert.match(app.toasts[0], /2 invoices stay in the Inbox, and say there why/);
});

test('"Not now" hides the offer, and readers do not see it', async () => {
  const app = harness(acme);
  const buttons = app.find(app.context.autoAcceptOffer(), (node) => node.tag === 'button');
  await buttons[1].onclick();
  assert.deepEqual(app.calls, [{ method: 'PATCH', path: '/api/vendors/acme', body: { auto_accept_declined: true } }]);
  app.context.S.vendors[0] = { ...acme, auto_accept_offer: undefined };
  assert.equal(app.context.autoAcceptOffer(), null);
});

test('an invoice says why it was not accepted, until a person accepts it', () => {
  const { context } = harness(acme);
  const doc = { status: 'pending', email: { check: { hold: ['It may be a credit note.', 'It is much higher than usual.'] } } };
  assert.equal(context.autoAcceptHold(doc), 'Not accepted automatically. It may be a credit note. It is much higher than usual.');
  assert.equal(context.autoAcceptHold({ ...doc, status: 'accepted' }), null);
  assert.equal(context.autoAcceptHold({ status: 'pending' }), null);
});

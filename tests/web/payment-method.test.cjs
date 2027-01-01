const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

const words = (n) => !n || n.hidden ? '' : typeof n === 'object' ? (n.children || []).flat(Infinity).map(words).join(' ') : String(n);

/** The payment details of an Inbox invoice, with the payee that it prints. */
async function panel({ payee, method = '', vendor = { id: 'v', name: 'Alpenstrom Service GmbH', other_names: ['Alpenstrom AG'] }, saved }) {
  const h = (tag, attrs = {}, ...children) => ({ tag, ...attrs, children, value: attrs.value ?? '',
    append(...items) { this.children.push(...items); }, replaceChildren(...items) { this.children = items; }, setAttribute() {}, addEventListener() {} });
  const value = (text) => ({ raw: text, value: text, state: 'value', evidence: { page: 1, quote: text } });
  const data = { status: 'completed', review: { revision: 0, fields: {} }, comparisons: {},
    invoice_details: { fields: saved ? { payment_method: saved } : {} },
    invoice_detail_suggestions: { collection_notices: [{ page: 1, quote: 'Zahlung per Lastschrift oder Überweisung' }] },
    analysis: { classification: 'ordinary_invoice', warnings: [], instructions: [{ id: 'p', evidence: { page: 1 }, warnings: [], qr: {},
      printed: { payee: value(payee), iban: value('AT611904300234573201') } }] } };
  const ctx = vm.createContext({ ...require('./language.cjs'), h, inp: (value, attrs = {}) => h('input', { value, ...attrs }), field: (label, input) => h('label', {}, label, input),
    Map, currentOrg: 'org', S: { vendors: [vendor] }, icon: () => '', setTimeout: () => {}, fmtDate: (date) => date, toast: () => {}, fail: assert.fail,
    api: async (_, url) => url.endsWith('/payment-code') ? { problems: ['Not tested here.'] } : data });
  const source = fs.readFileSync('web/app.js', 'utf8');
  vm.runInContext(source.slice(source.indexOf('function fieldSource('), source.indexOf('function docPane(')), ctx);
  vm.runInContext(source.slice(source.indexOf('// ---------- payment review ----------'), source.indexOf('// ---------- tags ----------')), ctx);
  const notices = h('div');
  const choice = { value: method };
  const doc = { id: 'doc', status: 'pending', vendor_id: vendor.id, vendor: vendor.name };
  const section = ctx.paymentPanel(doc, null, undefined, false, { notices, method: { element: h('div'), value: () => choice.value }, dueDate: () => '2026-12-17' });
  await section.paymentReady;
  assert.equal(section.textContent, undefined);
  return { section, notices: () => words(notices), choose(next) { choice.value = next; section.drawSummary(); }, shown: () => words(section.children[0]), code: () => !section.children[1].hidden };
}

test('the payee is shown only if somebody else than the vendor gets the money', async () => {
  for (const payee of ['Alpenstrom Service GmbH', 'ALPENSTROM SERVICE', 'Alpenstrom Service Ges.m.b.H.', 'Alpenstrom']) {
    assert.doesNotMatch((await panel({ payee })).shown(), /Payee/, payee);
  }
  const other = (await panel({ payee: 'Nordfactor Bank AG' })).shown();
  assert.match(other, /Payee Nordfactor Bank AG Not the vendor/);
  // Without a vendor, nobody can say whether it is the same.
  const unknown = (await panel({ payee: 'Nordfactor Bank AG', vendor: {} })).shown();
  assert.match(unknown, /Payee Nordfactor Bank AG/);
  assert.doesNotMatch(unknown, /Not the vendor/);
});

test('nothing is offered to transfer for a direct debit or a paid invoice', async () => {
  const app = await panel({ payee: 'Alpenstrom Service GmbH' });
  assert.match(app.notices(), /Choose under Payment how it is paid/);
  assert.match(app.shown(), /Confirm account.*AT61 1904/);
  app.choose('direct_debit');
  assert.match(app.shown(), /collects the amount, due on 2026-12-17/);
  assert.doesNotMatch(app.shown(), /Confirm account|AT61/);
  assert.equal(app.code(), false);
  assert.equal(app.notices().trim(), '');
  app.choose('paid');
  assert.match(app.shown(), /Nothing is left to pay/);
  app.choose('transfer');
  assert.match(app.shown(), /Confirm account.*AT61 1904/);
});

test('the answer about the QR code waits until a changed choice is saved', async () => {
  const app = await panel({ payee: 'Alpenstrom Service GmbH', method: 'direct_debit', saved: 'direct_debit' });
  app.choose('transfer');
  assert.equal(app.code(), false);
});

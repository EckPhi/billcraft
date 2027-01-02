const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

const source = fs.readFileSync('web/app.js', 'utf8');
const part = (from, to) => source.slice(source.indexOf(from), source.indexOf(to, source.indexOf(from)));
const text = (node) => typeof node === 'object' && node ? (node.children ?? []).flat(Infinity).map(text).join(' ') : node === false ? '' : String(node ?? '');
const all = (node) => typeof node === 'object' && node ? [node, ...(node.children ?? []).flat(Infinity).flatMap(all)] : [];

/** The view of one accepted invoice, with the answer of the server about its payment. */
async function pane(doc, data = {}, { role = 'editor', draft, vendors = [] } = {}) {
  const h = (tag, attrs = {}, ...children) => ({ tag, attrs, children,
    replaceChildren(...nodes) { this.children = nodes; }, append(...nodes) { this.children.push(...nodes); } });
  const calls = [];
  const ctx = vm.createContext({ ...require('./language.cjs'),
    can: (wanted) => role !== 'reader' || wanted === 'reader', only: (wanted, element) => role !== 'reader' ? element : null, editable: (...content) => content, h, icon() {}, currentOrg: 'org', openViewer: null, toast() {}, fail(error) { throw error; },
    S: { state: { role, erpConnection: true }, docs: [], vendors, destinations: [], ui: { inboxInvoiceDrafts: new Map(draft ? [['org:i1', draft]] : []) } },
    TYPE_LABELS: { invoice: 'Invoice', refund: 'Credit note' }, paymentDrafts: new Map(), money: (d) => `${d.amount}`, fmtDate: (date) => date, fmtTime: () => 'today',
    field: (label, input) => h('label', {}, label, input), sel: () => h('select'),
    invoiceAvatar() {}, providerLabel: () => 'Portal', pdfTextLine() {}, typeCheckNote() {}, sameInvoiceNote() {}, priceNotice() {}, tagEditor: () => 'the tags', effectiveTagNames: () => [],
    creditLinksLine() {}, remindersLine() {}, erpPaymentLine() {}, erpLines() {}, exportDialog: (ids) => calls.push(['export', ids]), erpPreview: async (ids) => calls.push(['preview', ids]),
    paymentCode: () => ({ element: 'the QR code', update() {} }), render: () => calls.push(['render']), reload: async () => {},
    api: async (method, url) => { calls.push([method, url]); return { review: { fields: {} }, ...data }; },
  });
  for (const [from, to] of [['const PAYMENT_METHODS', '\n'], ['/** What the invoice says about its vendor, as', '/** For a page without the app'], ['const PAYMENT_FIELDS', '\n'],
    ['/** What the document says about a payment, as one', '/** A company name without'], ['const decimalKey', '\n'], ['function invoiceBankAccounts(', 'function vendorBankAccountOptions('], ['const INVOICE_VENDOR_FIELDS', ';']]) {
    vm.runInContext(part(from, to), ctx);
  }
  const element = ctx.invoicePane({ id: 'i1', type: 'invoice', vendor: 'Muster GmbH', vendor_id: 'v1', invoice_id: 'R-1', date: '2026-12-01', amount: 20, ...doc });
  await new Promise(setImmediate);
  return { ctx, calls, element, shown: () => text(element).replace(/\s+/g, ' '), fields: () => all(element).filter((node) => ['input', 'select', 'textarea'].includes(node.tag)),
    press: (label) => all(element).find((node) => node.tag === 'button' && text(node).trim() === label).attrs.onclick() };
}

test('the view shows the saved details without a form, and has the actions in its title', async () => {
  const view = await pane({ note: 'For the office' }, {
    invoice_details: { fields: { due_date: '2026-12-15', service_start: '2026-11-01', service_end: '2026-11-30', payment_method: 'transfer', subtotal: '16.67' } },
    review: { fields: { iban: 'AT611904300234573201' } },
  });
  assert.match(view.shown(), /Due date 2026-12-15 .*Service period 2026-11-01 – 2026-11-30 .*Transfer · AT61 1904 3002 3457 3201 Confirmed .*For the office/);
  assert.match(view.shown(), /the QR code.*the tags/);
  assert.doesNotMatch(view.shown(), /16\.67|Missing/);
  assert.equal(view.fields().length, 0);
  const head = all(view.element).find((node) => node.attrs?.class === 'invoice-head');
  assert.match(text(head).replace(/\s+/g, ' '), /Delete ERP preview Export Edit/);
  view.press('Edit');
  assert.equal(view.ctx.S.ui.editing, 'i1');
  assert.deepEqual(view.calls.at(-1), ['render']);
});

test('the view names missing values and says whether an account is confirmed', async () => {
  const iban = { state: 'value', value: 'AT611904300234573201' };
  const view = await pane({ invoice_id: '', amount: null }, { analysis: { instructions: [{ id: 'a', printed: { iban } }] } });
  assert.match(view.shown(), /Missing invoice number, total/);
  assert.match(view.shown(), /AT61 1904 3002 3457 3201 Not confirmed/);
  const two = await pane({}, { analysis: { instructions: [{ id: 'a', printed: { iban } }, { id: 'b', printed: { iban: { ...iban, value: 'DE89370400440532013000' } } }] } });
  assert.match(two.shown(), /The account is not clear yet/);
  const debit = await pane({}, { invoice_details: { fields: { payment_method: 'direct_debit' } }, analysis: { instructions: [{ id: 'a', printed: { iban } }] } });
  assert.match(debit.shown(), /Payment Direct debit/);
  assert.doesNotMatch(debit.shown(), /AT61|QR code/);
  const credit = await pane({ type: 'refund' }, { analysis: { instructions: [{ id: 'a', printed: { iban } }] } });
  assert.doesNotMatch(credit.shown(), /Payment|QR code/);
});

test('the view offers to update the vendor, but not with details that a person removed', async () => {
  const data = { invoice_suggestions: { vendor_vat_id: { value: 'ATU12345678', evidence: { page: 1 } } } };
  const vendors = [{ id: 'v1', name: 'Muster GmbH' }];
  assert.match((await pane({}, data, { vendors })).shown(), /ATU12345678.*Update vendor/);
  assert.doesNotMatch((await pane({ metadata: { invoice_ocr_reviewed: ['vendor_vat_id'] } }, data, { vendors })).shown(), /ATU12345678/);
  assert.match((await pane({ metadata: { invoice_vendor_details: { vendor_vat_id: 'ATU87654321' } } }, data, { vendors })).shown(), /ATU87654321/);
});

test('changes that were not saved can be continued or discarded', async () => {
  assert.doesNotMatch((await pane({})).shown(), /did not save/);
  const view = await pane({}, {}, { draft: { values: { note: 'new' } } });
  assert.match(view.shown(), /did not save/);
  view.press('Continue');
  assert.equal(view.ctx.S.ui.editing, 'i1');
  view.press('Discard changes');
  assert.equal(view.ctx.S.ui.inboxInvoiceDrafts.size, 0);
});

test('people who may only read get no actions, but all details', async () => {
  const view = await pane({}, {}, { role: 'reader' });
  const head = text(all(view.element).find((node) => node.attrs?.class === 'invoice-head'));
  assert.match(head, /All details/);
  assert.doesNotMatch(head, /Delete|Export|ERP|Edit/);
});

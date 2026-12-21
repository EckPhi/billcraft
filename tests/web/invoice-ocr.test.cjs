const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

test('OCR prefills a pending invoice without replacing saved or manually cleared fields', async () => {
  const inputs = [];
  const requests = [];
  let receiveSuggestions;
  const h = (tag, attrs = {}, ...children) => {
    const node = {
      tag, attrs, children, value: attrs.value ?? '',
      addEventListener(event, listener) { this[event] = listener; },
      append(...items) { this.children.push(...items); },
      replaceChildren() { this.children = []; },
    };
    if (tag === 'input') inputs.push(node);
    return node;
  };
  const ctx = vm.createContext({
    h, inp: (value, attrs) => h('input', { ...attrs, value }),
    sel: (value) => ({ value }), field: (_, input) => input,
    TYPE_LABELS: {}, S: { vendors: [], destinations: [] },
    invoiceAvatar() {}, icon() {}, money() {}, providerLabel() {}, fmtTime() {},
    pdfTextLine() {}, tagEditor() {}, exportDialog() {}, toast() {}, render() {}, fail(error) { throw error; },
    paymentPanel: (_, onResult) => { receiveSuggestions = onResult; },
    api: async (method, url, body) => requests.push({ method, url, body }),
    reload: async () => {},
  });
  const source = fs.readFileSync('web/app.js', 'utf8');
  vm.runInContext(source.slice(source.indexOf('function docPane('), source.indexOf('function exportDialog(')), ctx);
  vm.runInContext(source.slice(source.indexOf('async function acceptInboxInvoice('), source.indexOf('function inboxPage(')), ctx);
  const review = {};
  const invoice = {
    id: 'invoice', status: 'pending', provider: 'scan', date: '', vendor: 'Existing vendor',
    metadata: { invoice_ocr_reviewed: ['currency'] },
  };
  const pane = ctx.docPane(invoice, undefined, review);
  assert.equal(review.hasUnsavedChanges(), false);
  const [vendor, id, date, total, currency] = inputs;
  date.input();
  const suggestion = (value) => ({ value, evidence: { page: 1 } });
  receiveSuggestions({ invoice_suggestions: {
    vendor: suggestion('Other vendor'), invoice_id: suggestion('0007'), date: suggestion('2026-12-21'),
    amount: suggestion('19.99'), currency: suggestion('EUR'),
    vendor_vat_id: suggestion('ATU12345678'),
  } }, 'org');
  assert.deepEqual(inputs.slice(0, 5).map((input) => input.value), ['Existing vendor', '0007', '', '19.99', '']);
  await ctx.acceptInboxInvoice(invoice, review);
  assert.deepEqual(requests, []);
  total.value = '';
  total.input();
  receiveSuggestions({ invoice_suggestions: { amount: suggestion('99.99') } }, 'org');
  assert.equal(total.value, '');
  const buttons = pane.children.at(-1).children.at(-1).children;
  await buttons.find((button) => button?.children?.includes('Save')).attrs.onclick();
  assert.equal(requests[0].body.amount, null);
  assert.equal(requests[0].body.invoice_vendor_details.vendor_vat_id, 'ATU12345678');
  assert.deepEqual(Array.from(requests[0].body.invoice_ocr_reviewed), ['date', 'amount']);
  assert.equal(requests[0].url, '/api/documents/invoice');
  assert.equal(vendor.value, 'Existing vendor');
  assert.equal(id.value, '0007');
  assert.equal(currency.value, '');
  const reopened = {};
  ctx.docPane({ ...invoice, invoice_id: '0007' }, undefined, reopened);
  await ctx.acceptInboxInvoice(invoice, reopened);
  assert.equal(requests[1].url, '/api/documents/status');
  assert.equal(requests[1].body.status, 'accepted');
});

const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

function harness() {
  const inputs = [];
  const nodes = [];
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
    nodes.push(node);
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
  return { ctx, inputs, nodes, requests, receive: (data) => receiveSuggestions(data, 'org') };
}

test('OCR prefills a pending invoice without replacing saved or manually cleared fields', async () => {
  const { ctx, inputs, requests, receive } = harness();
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
  receive({ invoice_suggestions: {
    vendor: suggestion('Other vendor'), invoice_id: suggestion('0007'), date: suggestion('2026-12-21'),
    amount: suggestion('19.99'), currency: suggestion('EUR'),
    vendor_vat_id: suggestion('ATU12345678'),
  } });
  assert.deepEqual(inputs.slice(0, 5).map((input) => input.value), ['Existing vendor', '0007', '', '19.99', '']);
  await ctx.acceptInboxInvoice(invoice, review);
  assert.deepEqual(requests, []);
  total.value = '';
  total.input();
  receive({ invoice_suggestions: { amount: suggestion('99.99') } });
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

test('detailed review saves exact amounts, a clear, and intentionally removed OCR rows', async () => {
  const { ctx, nodes, requests, receive } = harness();
  const review = {};
  const invoice = { id: 'detailed', status: 'pending', date: '', metadata: {} };
  ctx.docPane(invoice, undefined, review);
  const input = (label) => nodes.findLast((node) => node.attrs["aria-label"] === label && node.tag === 'input');
  const suggestion = (value, page = 1) => ({ value, evidence: { page } });
  const result = { invoice_details: {}, invoice_detail_suggestions: { details: {
    fields: { due_date: suggestion('2026-12-15'), total: suggestion('41.1234567890123456789') },
    items: [{ description: suggestion('Continued item', 2), amount: suggestion('1.00001', 2) }],
    accounts: [{ bank_name: suggestion('First Bank') }, { bank_name: suggestion('Second Bank') }],
  } } };
  receive(result);
  assert.equal(input('Due date').value, '2026-12-15');
  assert.equal(input('Bank name 2').value, 'Second Bank');
  assert.ok(nodes.some((node) => node.attrs['aria-label'] === 'Source for Description, page 2'));
  const due = input('Due date');
  due.value = '';
  due.attrs.oninput();
  nodes.find((node) => node.attrs['aria-label'] === 'Remove Line item 1').attrs.onclick();
  receive(result);
  assert.equal(due.value, '');
  assert.equal(review.hasUnsavedChanges(), true);
  await nodes.find((node) => node.children.includes('Save')).attrs.onclick();
  const details = requests[0].body.invoice_details;
  assert.equal(details.fields.total, '41.1234567890123456789');
  assert.equal(details.fields.due_date, null);
  assert.equal(details.items.length, 0);
  assert.equal(details.accounts[1].bank_name, 'Second Bank');

  ctx.docPane(invoice, undefined, {});
  receive({ ...result, invoice_details: details });
  assert.equal(input('Due date').value, '');
});

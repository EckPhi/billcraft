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
      isConnected: true, closest() { return null; }, focus() { node.focused = true; }, setAttribute(key, value) { this.attrs[key] = value; },
      classes: new Set(), classList: { toggle(name, on) { node.classes[on ? 'add' : 'delete'](name); } },
      addEventListener(event, listener) {
        const before = this[event];
        this[event] = (...args) => { before?.(...args); return listener(...args); };
      },
      dispatchEvent(event) { this[event.type]?.(event); this.attrs[`on${event.type}`]?.(event); },
      append(...items) { assert.ok(!items.includes(null), "A browser prints null as text"); this.children.push(...items); },
      replaceChildren(...children) { assert.ok(!children.includes(null), "A browser prints null as text"); this.children = children; },
    };
    if (tag === 'input') inputs.push(node);
    nodes.push(node);
    return node;
  };
  const status = [];
  const ctx = vm.createContext({ ...require('./language.cjs'),
    ...require('./roles.cjs'),
    Event, h, inp: (value, attrs) => h('input', { ...attrs, value }),
    sel: (value, _, attrs = {}) => Object.assign(h('select', attrs), { value: value ?? '' }), field: (_, input) => input,
    TYPE_LABELS: {}, paymentDrafts: new Map(), currentOrg: "org", S: { docs: [], vendors: [], destinations: [], ui: { inboxInvoiceDrafts: new Map() } },
    invoiceAvatar() {}, icon() {}, money() {}, providerLabel() {}, fmtTime() {},
    pdfTextLine() {}, erpLines() {}, erpPaymentLine() {}, creditLinksLine() {}, remindersLine() {}, tagEditor() {}, effectiveTagNames: () => [], exportDialog() {}, toast() {}, render() {}, fail(error) { throw error; },
    paymentPanel: (_, onResult) => { receiveSuggestions = onResult; },
    api: async (method, url, body) => requests.push({ method, url, body }),
    reload: async () => {},
  });
  const source = fs.readFileSync('web/app.js', 'utf8');
  vm.runInContext(source.slice(source.indexOf('function fieldSource('), source.indexOf('function exportDialog(')), ctx);
  vm.runInContext(source.slice(source.indexOf('const INVOICE_VENDOR_FIELDS'), source.indexOf('function vendorForm(')), ctx);
  vm.runInContext(source.slice(source.indexOf('async function acceptInboxInvoice('), source.indexOf('function inboxPage(')), ctx);
  // The viewer needs a browser. Its picker, which fills the fields, does not.
  ctx.reviewViewer = (_, picker) => {
    ctx.picker = picker;
    picker.view = { element: h('section'), draw: (text) => status.push(text), paint() {}, retry() {}, leave() {}, contains: () => false };
    return picker.view;
  };
  return { ctx, inputs, nodes, requests, status, receive: (data) => receiveSuggestions(data, 'org') };
}

test('the vendor notice follows the form, and updating the vendor keeps its edits', async () => {
  const { ctx, nodes, requests, receive } = harness();
  const text = (node) => typeof node === 'object' && node ? node.children.flat(Infinity).map(text).join('') : String(node ?? '');
  const notice = () => nodes.filter((node) => node.attrs?.class === 'notice vendor-update').at(-1);
  let draws = 0;
  ctx.render = () => { draws += 1; };
  ctx.S.vendors = [{ id: 'v1', name: 'Muster GmbH', iban: 'DE89370400440532013000' }];
  const invoice = { id: 'invoice', status: 'pending', provider: 'scan', date: '', vendor: 'Muster GmbH', vendor_id: 'v1', metadata: {} };
  const suggestion = (value) => ({ value, evidence: { page: 1 } });
  const evidence = {
    invoice_suggestions: { vendor_vat_id: suggestion('ATU12345678') },
    found_ibans: [{ iban: 'AT611904300234573201', page: 1 }, { iban: 'DE89370400440532013000', page: null }],
  };
  ctx.docPane(invoice, undefined, {});
  receive(evidence);
  assert.match(text(notice()), /another IBAN/, 'the saved IBAN is only in the e-invoice data');
  const vat = nodes.filter((node) => node.tag === 'input' && node.value === 'ATU12345678').at(-1);
  vat.value = 'ATU1234567';
  vat.input();
  assert.match(text(notice()), /ATU1234567(?!8)/);
  nodes.findLast((node) => node.attrs['aria-label'] === 'Use printed value ATU12345678 for VAT ID').attrs.onclick();
  assert.match(text(notice()), /ATU12345678/);

  ctx.docPane({ ...invoice, status: 'accepted' }, undefined, {});
  receive(evidence);
  await nodes.findLast((node) => node.tag === 'button' && text(node) === 'Update vendor').onclick();
  assert.equal(requests.at(-1).url, '/api/vendors/v1');
  assert.equal(requests.at(-1).body.vat_id, 'ATU12345678');
  assert.equal(draws, 1);
  assert.equal(ctx.S.ui.inboxInvoiceDrafts.get('org:invoice').values.vendor_vat_id, 'ATU12345678');
});

test('another IBAN is mentioned once in an open Inbox invoice', () => {
  const { ctx, receive } = harness();
  const text = (node) => typeof node === 'object' && node ? (node.children ?? []).flat(Infinity).map(text).join('') : String(node ?? '');
  const iban = 'AT611904300234573201';
  ctx.S.vendors = [{ id: 'v1', name: 'Muster GmbH', iban: 'DE89370400440532013000' }];
  const mail = { from_name: 'M', from_address: 'm@example.com' };
  const open = (check) => ctx.docPane({ id: 'mail', status: 'pending', provider: 'email', date: '', vendor_id: 'v1', metadata: {}, email: { ...mail, check } }, undefined, {});
  const pane = open({ verdict: 'invoice', ibans: [iban] });
  receive({ found_ibans: [{ iban, page: 1 }] });
  assert.equal(text(pane).match(/another IBAN/gi).length, 1);
  assert.match(text(open({ verdict: 'uncertain', reason: 'No text.' })), /Not sure if it is an invoice/);
});

test('saving untouched account rows keeps the warnings about the IBAN', () => {
  const { ctx, nodes, receive } = harness();
  const text = (node) => typeof node === 'object' && node ? node.children.flat(Infinity).map(text).join('') : String(node ?? '');
  const AT = 'AT611904300234573201';
  const DE = 'DE89370400440532013000';
  const shown = (vendor, data) => {
    nodes.length = 0;
    ctx.S.vendors = [{ id: 'v1', name: 'Muster GmbH', ...vendor }];
    ctx.docPane({ id: 'invoice', status: 'pending', provider: 'scan', date: '', vendor_id: 'v1', metadata: {} }, undefined, {});
    receive(data);
    const notice = nodes.filter((node) => node.attrs?.class === 'notice vendor-update').at(-1);
    const box = nodes.filter((node) => /(Add|Replace) IBAN/.test(node.attrs?.['aria-label'])).at(-1);
    return { text: text(notice), ticked: box?.attrs.checked };
  };
  const evidence = (iban, page) => ({
    found_ibans: [{ iban: AT, page: 1 }, { iban: DE, page: null }].filter((found) => found.iban === iban || page),
    invoice_detail_suggestions: { details: { accounts: [{ iban: { value: iban, evidence: { page: 1 } } }] } },
  });
  for (const invoice_details of [undefined, { accounts: [{ iban: AT, reference: '1' }] }]) {
    const own = shown({}, { ...evidence(AT), collection: true, invoice_details });
    assert.equal(own.ticked, false);
    assert.match(own.text, /not your own/);
  }
  for (const invoice_details of [undefined, { accounts: [{ iban: DE }] }]) {
    assert.match(shown({ iban: DE }, { ...evidence(DE, true), invoice_details }).text, /another IBAN/);
    const analysis = { instructions: [{ invoice_text: true, printed: { iban: { state: 'value', value: AT, evidence: { page: 1 } } } }] };
    assert.match(shown({ iban: DE }, { ...evidence(DE, true), invoice_details, analysis }).text, /another IBAN/);
  }
  const typed = shown({}, { ...evidence(AT), collection: true, invoice_details: { accounts: [{ iban: DE }] } });
  assert.equal(typed.ticked, true);
});

test('OCR prefills a pending invoice without replacing saved or manually cleared fields', async () => {
  const { ctx, inputs, nodes, requests, receive } = harness();
  const review = {};
  const invoice = {
    id: 'invoice', status: 'pending', provider: 'scan', date: '', vendor: 'Existing vendor',
    metadata: { invoice_ocr_reviewed: ['currency'] },
  };
  ctx.docPane(invoice, undefined, review);
  assert.equal(review.hasUnsavedChanges(), false);
  const [id, date, total, currency] = inputs;
  date.input();
  const suggestion = (value) => ({ value, ocr: true, evidence: { page: 1 } });
  receive({ invoice_suggestions: {
    vendor: suggestion('Other vendor'), invoice_id: suggestion('0007'), date: suggestion('2026-12-21'),
    amount: suggestion('19.99'), currency: suggestion('EUR'),
    vendor_vat_id: suggestion('ATU12345678'),
  } });
  assert.deepEqual(inputs.slice(0, 4).map((input) => input.value), ['0007', '', '19.99', '']);
  total.value = '';
  total.input();
  receive({ invoice_suggestions: { amount: suggestion('99.99') } });
  assert.equal(total.value, '');
  await nodes.find((node) => node.children.includes('Save')).attrs.onclick();
  assert.equal(requests[0].body.amount, null);
  assert.equal(requests[0].body.invoice_vendor_details.vendor_vat_id, 'ATU12345678');
  assert.deepEqual(Array.from(requests[0].body.invoice_ocr_reviewed), ['date', 'amount']);
  assert.equal(requests[0].url, '/api/documents/invoice');
  assert.ok(!('vendor' in requests[0].body), 'only the vendor list changes the vendor');
  assert.equal(id.value, '0007');
  assert.equal(currency.value, '');
  const reopened = {};
  ctx.docPane({ ...invoice, invoice_id: '0007' }, undefined, reopened);
  await ctx.acceptInboxInvoice(invoice, reopened);
  assert.equal(requests[1].url, '/api/documents/status');
  assert.equal(requests[1].body.status, 'accepted');
});

test('the printed date replaces the day a file arrived, but no saved or edited date', () => {
  const suggestion = (value) => ({ value, evidence: { page: 1 } });
  const date = (change, data = {}, edit) => {
    const { ctx, inputs, receive } = harness();
    ctx.docPane({ id: 'mail', status: 'pending', provider: 'email', date: '2026-12-21', vendor: 'Muster GmbH', invoice_id: '', metadata: {}, ...change }, undefined, {});
    const input = inputs[1];
    if (edit) {
      input.value = edit;
      input.input();
    }
    receive({ invoice_suggestions: { invoice_id: suggestion('0007'), date: suggestion('2026-12-20') }, ...data });
    return input.value;
  };
  assert.equal(date({}), '2026-12-20');
  assert.equal(date({ provider: 'local' }), '2026-12-20');
  assert.equal(date({}, {}, '2026-12-22'), '2026-12-22');
  assert.equal(date({ invoice_id: '0007' }), '2026-12-21', 'a person saved the values');
  assert.equal(date({ metadata: { invoice_ocr_reviewed: ['date'] } }), '2026-12-21');
  assert.equal(date({}, { invoice_field_sources: { date: { kind: 'manual' } } }), '2026-12-21');
  assert.equal(date({ provider: 'portal' }), '2026-12-21');
  assert.equal(date({ status: 'accepted' }), '2026-12-21');
});

test('detailed review saves exact amounts, a clear, and intentionally removed OCR rows', async () => {
  const { ctx, nodes, requests, receive } = harness();
  const review = {};
  const invoice = { id: 'detailed', status: 'pending', date: '', metadata: {} };
  ctx.docPane(invoice, undefined, review);
  const input = (label) => nodes.findLast((node) => node.attrs["aria-label"] === label && node.tag === 'input');
  const suggestion = (value, page = 1) => ({ value, ocr: true, evidence: { page } });
  const result = { invoice_details: {}, invoice_detail_suggestions: { details: {
    fields: { due_date: suggestion('2026-12-15'), total: suggestion('41.1234567890123456789') },
    items: [{ description: suggestion('Continued item', 2), amount: suggestion('1.00001', 2) }],
    accounts: [{ bank_name: suggestion('First Bank') }, { bank_name: suggestion('Second Bank') }],
  } } };
  receive(result);
  assert.equal(input('Due date').value, '2026-12-15');
  assert.equal(input('Bank name 2').value, 'Second Bank');
  assert.ok(nodes.some((node) => node.attrs['aria-label'] === 'Source for Line item 1, page 2'));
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
  const sources = requests[0].body.invoice_field_sources;
  assert.equal(sources['fields.due_date'].kind, 'manual');
  assert.equal(sources['accounts.1.bank_name'].kind, 'ocr');
  assert.equal(sources['accounts.1.bank_name'].page, 1);
  assert.equal(sources['items.0.description'], undefined);

  ctx.docPane(invoice, undefined, {});
  receive({ ...result, invoice_details: details });
  assert.equal(input('Due date').value, '');
});

test('a Mistral template hides excluded controls and retains saved values in edited rows', async () => {
  const { ctx, nodes, requests, receive } = harness();
  const document = { id: 'mistral', status: 'pending', metadata: {} };
  const pane = ctx.docPane(document, undefined, {});
  const candidate = (value) => ({ value, ocr: true, evidence: { page: 1 } });
  receive({
    template: ['items.quantity', 'invoice_details.po_number'],
    invoice_details: { fields: { due_date: '2027-01-03' }, items: [{ description: 'Paper', quantity: '2' }] },
    invoice_detail_suggestions: { details: { fields: { due_date: candidate('2027-01-05'), po_number: candidate('001') } } },
  });
  const visible = (el, label) => {
    if (!el || el.hidden) return false;
    if (el.attrs?.['aria-label'] === label) return true;
    return el.children?.flat(Infinity).some((child) => typeof child === 'object' && visible(child, label)) || false;
  };
  assert.equal(visible(pane, 'Due date'), false);
  assert.equal(visible(pane, 'Description 1'), false);
  assert.equal(visible(pane, 'Quantity 1'), true);
  assert.equal(visible(pane, 'Purchase order number'), true);
  const quantity = nodes.find(n => n.attrs['aria-label'] === 'Quantity 1' && n.tag === 'input');
  quantity.value = '3';
  quantity.attrs.oninput();
  await nodes.find(n => n.children.includes('Save')).attrs.onclick();
  const details = requests.at(-1).body.invoice_details;
  assert.equal(details.items[0].description, 'Paper');
  assert.equal(details.items[0].quantity, '3');
  assert.equal(details.fields.po_number, '001');
  assert.equal(details.fields.due_date, undefined);
});

test('service dates stay visible with a custom Mistral template and are saved with the rows', async () => {
  const { ctx, nodes, requests, receive } = harness();
  ctx.docPane({ id: 'period', status: 'pending', metadata: {} }, undefined, {});
  const printed = (value) => ({ value, evidence: { page: 1 } });
  receive({
    template: ['invoice_details.po_number'],
    invoice_details: { items: [{ description: 'Power', service_start: '2026-11-01', service_end: '2026-11-30' }] },
    invoice_detail_suggestions: { details: { fields: {
      service_start: printed('2026-11-01'), service_end: printed('2026-11-30') } } },
  });
  const input = (label) => nodes.findLast((n) => n.attrs['aria-label'] === label && n.tag === 'input');
  assert.equal(input('Service from').value, '2026-11-01');
  assert.equal(input('Service through').value, '2026-11-30');
  const end = input('Service through 1');
  end.value = '2026-10-31';
  end.attrs.oninput();
  await nodes.find((n) => n.children.includes('Save')).attrs.onclick();
  const { fields, items } = requests.at(-1).body.invoice_details;
  assert.equal(fields.service_start, '2026-11-01');
  assert.equal(fields.service_end, '2026-11-30');
  assert.equal(items[0].service_start, '2026-11-01');
  assert.equal(items[0].service_end, '2026-10-31');
});

test('a printed period is adopted as a pair and disappears when a later analysis withdraws it', async () => {
  const { ctx, nodes, requests, receive } = harness();
  const printed = (value) => ({ value, evidence: { page: 1 } });
  const suggest = (from, through) => ({ details: { fields: { service_start: printed(from), service_end: printed(through) } } });
  const input = (label) => nodes.findLast((n) => n.attrs['aria-label'] === label && n.tag === 'input');
  ctx.docPane({ id: 'saved', status: 'accepted', metadata: {} }, undefined, {});
  receive({ invoice_details: { fields: { service_start: '2026-02-01', service_end: '2026-02-28' } },
    invoice_detail_suggestions: suggest('2026-01-01', '2026-01-31') });
  nodes.find((n) => n.attrs['aria-label'] === 'Use printed value 2026-01-01 for Service from').attrs.onclick();
  assert.equal(input('Service through').value, '2026-01-31');
  await nodes.find((n) => n.children.includes('Save')).attrs.onclick();
  assert.deepEqual({ ...requests.at(-1).body.invoice_details.fields }, { service_start: '2026-01-01', service_end: '2026-01-31' });

  ctx.docPane({ id: 'pending', status: 'pending', metadata: {} }, undefined, {});
  receive({ invoice_details: {}, invoice_detail_suggestions: suggest('2026-01-01', '2026-01-31') });
  assert.equal(input('Service from').value, '2026-01-01');
  receive({ invoice_details: {}, invoice_detail_suggestions: { details: { fields: {} }, several_periods: true } });
  assert.equal(input('Service from').value, '');
  await nodes.findLast((n) => n.children.includes('Save')).attrs.onclick();
  assert.equal(requests.at(-1).body.invoice_details?.fields?.service_start, undefined);
  assert.equal(requests.at(-1).body.invoice_field_sources?.['fields.service_start'], undefined);
});

test('a later analysis never replaces one date of a period, or fills a reopened draft with old dates', async () => {
  const { ctx, nodes, requests, receive } = harness();
  const printed = (value) => ({ value, evidence: { page: 1 } });
  const suggest = (from, through) => ({ invoice_details: {}, invoice_detail_suggestions: { details: { fields: { service_start: printed(from), service_end: printed(through) } } } });
  const input = (label) => nodes.findLast((n) => n.attrs['aria-label'] === label && n.tag === 'input');
  const type = (label, value) => { input(label).value = value; input(label).attrs.oninput(); };
  ctx.docPane({ id: 'edited', status: 'pending', metadata: {} }, undefined, {});
  receive(suggest('2026-01-01', '2026-01-31'));
  type('Service from', '2026-01-02');
  receive(suggest('2026-02-01', '2026-02-28'));
  await nodes.findLast((n) => n.children.includes('Save')).attrs.onclick();
  const { invoice_details, invoice_field_sources } = requests.at(-1).body;
  assert.deepEqual([invoice_details.fields.service_start, invoice_details.fields.service_end], ['2026-01-02', '2026-01-31']);
  assert.equal(invoice_field_sources['fields.service_end'].kind, 'manual');

  ctx.docPane({ id: 'reopened', status: 'pending', metadata: {} }, undefined, {});
  receive(suggest('2026-01-01', '2026-01-31'));
  type('Purchase order number', 'PO-1');
  ctx.docPane({ id: 'reopened', status: 'pending', metadata: {} }, undefined, {});
  receive({ invoice_details: {}, invoice_detail_suggestions: { details: { fields: {} } } });
  assert.equal(input('Purchase order number').value, 'PO-1');
  assert.equal(input('Service from').value, '');
});

test('editing one saved date keeps the other with its source', async () => {
  const { ctx, nodes, requests, receive } = harness();
  const input = (label) => nodes.findLast((n) => n.attrs['aria-label'] === label && n.tag === 'input');
  const saved = { invoice_details: { fields: { service_start: '2026-01-01', service_end: '2026-01-31' } }, invoice_field_sources: { 'fields.service_end': { kind: 'printed' } } };
  const open = () => ctx.docPane({ id: 'saved', status: 'pending', metadata: {} }, undefined, {});
  open();
  // The person is faster than the saved details.
  input('Service from').value = '2026-01-02';
  input('Service from').attrs.oninput();
  receive(saved);
  assert.equal(input('Service through').value, '2026-01-31');
  input('Service from').attrs.oninput();
  open();
  receive(saved);
  await nodes.findLast((n) => n.children.includes('Save')).attrs.onclick();
  const { invoice_details, invoice_field_sources } = requests.at(-1).body;
  assert.equal(invoice_details.fields.service_start, '2026-01-02');
  assert.notEqual(invoice_details.fields.service_end, null);
  assert.equal(Object.hasOwn(invoice_field_sources, 'fields.service_end'), false);
});

test('Mistral orders issue and due dates together in the invoice details section', () => {
  const { ctx, inputs, receive } = harness();
  const pane = ctx.docPane({id:'i',status:'pending'}, undefined, {});
  const issue = inputs.find(el => el.attrs.type === 'date' && !el.attrs['aria-label']);
  const due = inputs.find(el => el.attrs['aria-label'] === 'Due date');
  const sequence = (node) => !node || node.hidden ? [] :
    [node, ...(node.children || []).flat(Infinity)
      .filter(el => el && typeof el === 'object').flatMap(sequence)];
  receive({template:['invoice_details.due_date','invoice_details.issue_date']});
  const order = sequence(pane).filter(el => el === issue || el === due);
  assert.deepEqual(order.map(el => el.attrs['aria-label'] || 'Issue date'), ['Due date', 'Issue date']);
});

test('Inbox vendor selection preserves detailed invoice drafts for review', async () => {
  const { ctx, nodes, requests, receive } = harness();
  ctx.S.vendors = [{ id: 'vendor-1', name: 'Extracted seller' }];
  const invoice = { id: 'inbox', status: 'pending', metadata: {} };
  ctx.docPane(invoice, undefined, {});
  const result = {
    invoice_suggestions: { vendor: { value: 'Extracted seller', evidence: { page: 1 } } },
    invoice_detail_suggestions: { details: { fields: {
      due_date: { value: '2026-12-15', evidence: { page: 1 } },
    } } },
  };
  receive(result);
  const input = () => nodes.findLast((node) => node.attrs["aria-label"] === 'Due date');
  input().value = '2026-12-17';
  input().attrs.oninput();
  const option = nodes.findLast((node) => node.attrs.class === 'vendor-option');
  assert.equal(option.children[0].children.join(''), 'Extracted seller · Suggested');
  assert.deepEqual(requests, []);
  await option.attrs.onclick({ currentTarget: option });
  assert.equal(requests[0].url, '/api/documents/inbox/vendor');
  assert.equal(requests[0].body.vendor_id, 'vendor-1');

  ctx.docPane({ ...invoice, vendor: 'Extracted seller', vendor_id: 'vendor-1' }, undefined, {});
  receive(result);
  assert.equal(input().value, '2026-12-17');
});

test('copying invoice bank details keeps each account together and requires selection', () => {
  const { ctx, nodes } = harness();
  const accounts = ctx.invoiceBankAccounts({
    review: { fields: { iban: 'reviewed-iban', bic: 'reviewed-bic' } },
    invoice_details: { accounts: [{ iban: 'first-iban' }, { bic: 'unrelated-bic' }, { iban: 'second-iban', bic: 'second-bic' }] },
  });
  assert.equal(accounts.length, 2);
  const bank = ctx.vendorAccounts({});
  const values = () => JSON.parse(JSON.stringify(bank.values()));
  ctx.vendorBankAccountOptions(accounts, bank, {});
  const buttons = nodes.filter((node) => node.children.includes('Copy account'));
  assert.deepEqual(values(), { iban: '', bic: '', other_accounts: [] });
  buttons[1].attrs.onclick();
  buttons[0].attrs.onclick();
  buttons[0].attrs.onclick();
  assert.deepEqual(values(), { iban: 'SECOND-IBAN', bic: 'second-bic', other_accounts: [{ iban: 'FIRST-IBAN', bic: '' }] });
});

test('the Inbox vendor picker shows the selected source, detected-name OCR evidence, and supplier review', () => {
  const { ctx, nodes, receive } = harness();
  const sources = [];
  ctx.paymentSource = (...args) => sources.push(args);
  ctx.S.vendors = [{ id: 'selected', name: 'Selected seller' }];
  const invoice = { id: 'inbox', status: 'pending', metadata: {}, vendor_id: 'selected' };
  ctx.docPane(invoice, undefined, {});
  const evidence = { page: 2, quote: 'Extracted seller' };
  receive({
    invoice_field_sources: { vendor: { kind: 'manual' } },
    invoice_suggestions: { vendor: { value: 'Extracted seller', ocr: true, evidence } },
  });
  const selected = nodes.findLast((node) => node.attrs['aria-label'] === 'Source for Vendor');
  assert.equal(selected.children[0].children[0], 'Manual');
  const detected = nodes.findLast((node) => node.children.includes('Detected vendor: Extracted seller'));
  assert.ok(detected.children.some((node) => node?.attrs?.['data-field-source'] === 'ocr'));
  assert.ok(nodes.some((node) => node.tag === 'summary' && node.children.includes('Supplier evidence')));
  nodes.find((node) => node.attrs["aria-label"] === 'Source for detected vendor, page 2').attrs.onclick();
  assert.deepEqual(sources, [[invoice, evidence, 'org', null, 'Invoice source']]);
});

const shown = (node) => !node || node.hidden ? ''
  : typeof node !== 'object' ? String(node) : (node.children || []).flat(Infinity).map(shown).join(' ');

test('a heading or a negative total asks for the type and never changes it', async () => {
  const { ctx, nodes, requests, receive } = harness();
  const heading = { page: 1, quote: 'Gutschrift Nr. 7' };
  const pane = ctx.docPane({ id: 'self-billed', status: 'pending', type: 'invoice', metadata: {} }, undefined, {});
  assert.doesNotMatch(shown(pane), /credit note\?/);
  receive({ invoice_details: {}, invoice_detail_suggestions: { details: { fields: {} }, credit_note: heading } });
  assert.match(shown(pane), /Is this a credit note\?.*The document says “Gutschrift Nr\. 7”\./);
  const save = () => nodes.findLast((n) => n.children.includes('Save')).attrs.onclick();
  await save();
  assert.equal(requests.at(-1).body.type, 'invoice');
  nodes.findLast((n) => n.tag === 'button' && n.children.includes('Credit note')).attrs.onclick();
  assert.doesNotMatch(shown(pane), /credit note\?/);
  await save();
  assert.equal(requests.at(-1).body.type, 'refund');
  assert.equal(requests.at(-1).body.invoice_field_sources.type.kind, 'manual');

  const negative = ctx.docPane({ id: 'negative', status: 'pending', type: 'invoice', metadata: {} }, undefined, {});
  receive({ invoice_suggestions: { amount: { value: '-12.00', evidence: { page: 1 } } } });
  assert.match(shown(negative), /Is this a credit note\?.*The total is negative\./);
  const accepted = ctx.docPane({ id: 'accepted', status: 'accepted', type: 'invoice', amount: -5, metadata: {} }, undefined, {});
  assert.doesNotMatch(shown(accepted), /credit note\?/);
});

test('the credited invoice is offered for credit notes, also with a Mistral template', async () => {
  const { ctx, nodes, requests, receive } = harness();
  const input = (label) => nodes.findLast((n) => n.attrs['aria-label'] === label && n.tag === 'input');
  const control = () => nodes.findLast((n) => n.tag === 'div' && n.children[0] === input('Credited invoice number'));
  ctx.docPane({ id: 'invoice', status: 'pending', type: 'invoice', metadata: {} }, undefined, {});
  assert.equal(control().hidden, true);
  // `.field` sets `display`, which would otherwise win over the attribute.
  assert.match(fs.readFileSync('web/style.css', 'utf8'), /^\.field\[hidden\] \{ display: none; \}$/m);
  ctx.docPane({ id: 'credit', status: 'pending', type: 'refund', metadata: {} }, undefined, {});
  assert.equal(control().hidden, false);
  receive({ template: ['invoice_details.po_number'], invoice_details: {},
    invoice_detail_suggestions: { details: { fields: { credited_invoice: { value: 'RE-1', evidence: { page: 1 } } } } } });
  assert.equal(input('Credited invoice number').value, 'RE-1');
  await nodes.findLast((n) => n.children.includes('Save')).attrs.onclick();
  assert.equal(requests.at(-1).body.invoice_details.fields.credited_invoice, 'RE-1');
});

test('a credited invoice is filled in only once the document is a credit note', async () => {
  const { ctx, nodes, requests, receive } = harness();
  const input = () => nodes.findLast((n) => n.attrs['aria-label'] === 'Credited invoice number' && n.tag === 'input');
  const control = () => nodes.findLast((n) => n.tag === 'div' && n.children[0] === input());
  const save = () => nodes.findLast((n) => n.children.includes('Save')).attrs.onclick();
  const result = { invoice_details: {}, invoice_detail_suggestions: { credit_note: { page: 1, quote: 'Gutschrift' },
    details: { fields: { credited_invoice: { value: 'RE-1', evidence: { page: 1 } } } } } };
  ctx.docPane({ id: 'ordinary', status: 'pending', type: 'invoice', metadata: {} }, undefined, {});
  receive(result);
  assert.equal(control().hidden, true);
  await save();
  assert.equal(requests.at(-1).body.invoice_details?.fields?.credited_invoice, undefined);
  nodes.findLast((n) => n.tag === 'button' && n.children.includes('Credit note')).attrs.onclick();
  assert.equal(input().value, 'RE-1');
  assert.equal(control().hidden, false);
  await save();
  assert.equal(requests.at(-1).body.invoice_details.fields.credited_invoice, 'RE-1');
});

test('Accept saves what the form shows first, and a failed save keeps the invoice in the Inbox', async () => {
  const { ctx, nodes, requests, receive } = harness();
  const review = {};
  const invoice = { id: 'new', status: 'pending', metadata: {}, ...COMPLETE, invoice_id: '' };
  ctx.docPane(invoice, undefined, review);
  receive({ ...PAID, invoice_suggestions: { invoice_id: { value: '0007', evidence: { page: 1 } } } });
  const { api } = ctx;
  ctx.api = async () => { throw new Error('Refused'); };
  await ctx.acceptInboxInvoice(invoice, review);
  assert.deepEqual(requests, []);
  assert.ok(nodes.some((n) => n.textContent === 'Refused' && n.hidden === false));
  ctx.api = api;
  await Promise.all([ctx.acceptInboxInvoice(invoice, review), ctx.acceptInboxInvoice(invoice, review)]);
  assert.deepEqual(requests.map((r) => r.url), ['/api/documents/new', '/api/documents/status']);
  assert.equal(requests[0].body.invoice_id, '0007');
});

const COMPLETE = { vendor: 'Acme', vendor_id: 'v1', invoice_id: '0007', date: '2026-12-01', amount: 5, currency: 'EUR', type: 'invoice' };
const PAID = { invoice_details: { fields: { payment_method: 'paid' } } };

/** An Inbox invoice in its form, with what Accept does there. */
function opened(change = {}, data = PAID) {
  const app = harness();
  const { ctx, nodes, requests } = app;
  const review = {};
  const invoice = { id: 'new', status: 'pending', metadata: {}, ...COMPLETE, ...change };
  const accept = ctx.h('button', {}, 'Accept');
  ctx.docPane(invoice, { accept }, review);
  const note = nodes.find((n) => n.attrs?.class === 'required-note small');
  if (data) app.receive(data);
  const label = (name) => nodes.findLast((n) => n.attrs?.['aria-label'] === name);
  return { ...app, invoice, review, label, note, dimmed: () => accept.classes.has('waits'),
    missing: () => note.hidden ? '' : note.children.flat(Infinity).map((n) => n?.children ? n.children.join('') : n).join(''),
    accept: async () => { await ctx.acceptInboxInvoice(invoice, review); return requests.map((r) => r.url); } };
}

test('Accept waits until every required field is set', async () => {
  const app = opened({ invoice_id: '', amount: null, currency: '' }, {});
  assert.equal(app.missing(), 'Missing: Invoice ID, Invoice total, Currency, How it is paid');
  assert.equal(app.dimmed(), true);
  assert.deepEqual(await app.accept(), []);
  assert.equal(app.label('Invoice ID').focused, true);
  assert.equal(app.label('Invoice ID').attrs['aria-invalid'], 'true');

  for (const [name, value] of [['Invoice ID', 'RE-1'], ['Invoice total', '0'], ['How it is paid', 'transfer']]) {
    Object.assign(app.label(name), { value });
    app.label(name).dispatchEvent(new Event('input'));
  }
  assert.equal(app.missing(), 'Missing: Currency');
  assert.equal(app.label('Invoice ID').attrs['aria-invalid'], 'false');
  Object.assign(app.nodes.find((n) => n.attrs?.maxlength === 3), { value: 'EUR' }).input();
  assert.equal(app.missing(), '');
  assert.equal(app.dimmed(), false);
  assert.deepEqual(await app.accept(), ['/api/documents/new', '/api/documents/status']);
});

test('a suggestion in the form counts as set, and the vendor has to be assigned', async () => {
  const method = { value: 'direct_debit', evidence: { page: 1, quote: 'Lastschrift' } };
  const read = { invoice_detail_suggestions: { details: { fields: { payment_method: method } } } };
  assert.equal(opened({}, read).missing(), '');
  assert.equal(opened({ vendor_id: null }, read).missing(), 'Missing: Vendor');
});

test('a credit note needs no way to pay, and another document needs nothing', () => {
  const app = opened({}, {});
  const type = app.nodes.find((n) => n.tag === 'select');
  assert.equal(app.missing(), 'Missing: How it is paid');
  type.value = 'refund';
  type.onchange();
  assert.equal(app.missing(), '');
  assert.equal(opened({ type: 'other', invoice_id: '', vendor_id: null }, {}).missing(), '');
});

test('the way to pay is not called missing before the saved one has arrived', async () => {
  const app = opened({ invoice_id: '' }, null);
  assert.equal(app.missing(), '');
  app.receive(PAID);
  assert.equal(app.missing(), 'Missing: Invoice ID');
});

test('a required field that a template leaves out is shown while it is missing', () => {
  const app = opened({ currency: '' }, { ...PAID, template: ['invoice_details.invoice_number'] });
  const grid = () => app.nodes.filter((n) => n.attrs?.class === 'grid2').flatMap((n) => n.children);
  const shows = (name) => grid().some((n) => n?.children?.some?.((child) => child?.attrs?.['aria-label'] === name || (name === 'Currency' && child?.attrs?.maxlength === 3)));
  assert.equal(shows('Currency'), true);
  assert.equal(shows('Invoice total'), false);
  // What BillCraft read for it is filled in, and visible.
  const invoice_suggestions = { currency: { value: 'EUR', evidence: { page: 1 } } };
  const filled = opened({ currency: '' }, { ...PAID, invoice_suggestions, template: ['invoice_details.invoice_number'] });
  assert.equal(filled.missing(), '');
  const input = filled.nodes.find((n) => n.attrs?.maxlength === 3);
  assert.equal(input.value, 'EUR');
  assert.ok(filled.nodes.some((n) => n.attrs?.class === 'grid2' && n.children.some((n) => n?.children?.includes?.(input))));
});

test('Accept does not hold up the form while the invoice is still being read', async () => {
  const app = opened({}, { text_pending: true });
  const notices = [];
  app.ctx.toast = (message) => notices.push(message);
  assert.deepEqual(await app.accept(), []);
  assert.match(notices[0], /still reading/);
  assert.equal(app.label('How it is paid').focused, undefined);
});

test('a suggestion is shown only while the field differs from it', () => {
  const { ctx, nodes, receive } = harness();
  const pane = ctx.docPane({ id: 'same', status: 'pending', amount: 342, metadata: {} }, undefined, {});
  const total = nodes.find((n) => n.attrs['aria-label'] === 'Invoice total');
  receive({ invoice_suggestions: { amount: { value: '342.00', evidence: { page: 1, quote: 'Total 342.00' } } } });
  assert.doesNotMatch(shown(pane), /Use it/);
  assert.ok(nodes.some((n) => n.attrs['aria-label'] === 'Source for Invoice total, page 1'));
  total.value = '340';
  total.input();
  assert.match(shown(pane), /Page 1.*shows.*342\.00.*Use it/);
  nodes.findLast((n) => n.attrs['aria-label'] === 'Use printed value 342.00 for Invoice total').attrs.onclick();
  assert.equal(total.value, '342.00');
  assert.doesNotMatch(shown(pane), /Use it/);
});

test('zeros at the start of a number count, but not in an amount', () => {
  const { ctx, receive } = harness();
  const pane = ctx.docPane({ id: 'zeros', status: 'pending', invoice_id: '123', amount: 5, metadata: {} }, undefined, {});
  receive({ invoice_suggestions: { invoice_id: { value: '00123', evidence: { page: 1 } }, amount: { value: '5.00', evidence: { page: 1 } } } });
  assert.match(shown(pane), /shows.*00123.*Use it/);
  assert.doesNotMatch(shown(pane), /5\.00/);
});

test('an invoice that was saved but not accepted opens with the saved values', async () => {
  const { ctx, nodes } = harness();
  const review = {};
  const calls = [];
  ctx.docPane({ id: 'kept', status: 'pending', invoice_id: 'OLD', metadata: {} }, undefined, review);
  const number = nodes.find((n) => n.attrs['aria-label'] === 'Invoice ID');
  number.value = 'NEW';
  number.input();
  ctx.api = async (method) => { calls.push(method); if (method === 'POST') throw new Error('Refused'); };
  ctx.reload = async (...parts) => { calls.push(...parts); };
  ctx.render = () => calls.push('render');
  await assert.rejects(ctx.acceptInboxInvoice({ id: 'kept' }, review), /Refused/);
  assert.deepEqual(calls, ['PATCH', 'docs', 'vendors', 'POST', 'render']);
});

test('an answered credit note question does not come back', async () => {
  const { ctx, nodes, requests, receive } = harness();
  const invoice = { id: 'self-billed', status: 'pending', type: 'invoice', metadata: {} };
  const pane = ctx.docPane(invoice, undefined, {});
  const result = { invoice_details: {}, invoice_detail_suggestions: { details: { fields: {} }, credit_note: { page: 1, quote: 'Gutschrift' } } };
  receive(result);
  nodes.findLast((n) => n.tag === 'button' && n.children.includes('Invoice')).attrs.onclick();
  assert.doesNotMatch(shown(pane), /credit note\?/);
  await nodes.findLast((n) => n.children.includes('Save')).attrs.onclick();
  assert.equal(requests.at(-1).body.type, 'invoice');
  assert.equal(requests.at(-1).body.invoice_field_sources.type.kind, 'manual');
  const reopened = ctx.docPane(invoice, undefined, {});
  receive({ ...result, invoice_field_sources: { type: { kind: 'manual' } } });
  assert.doesNotMatch(shown(reopened), /credit note\?/);
});

const printed = (value, page = 1) => ({ value, evidence: { page } });
const item = (description, from, through, page) => ({ description: printed(description, page),
  ...(from ? { service_start: printed(from, page), service_end: printed(through, page) } : {}) });
const analysis = (...items) => ({ invoice_details: {}, invoice_detail_suggestions: { details: { fields: {}, items } } });
function itemEditor() {
  const { ctx, nodes, requests, receive } = harness();
  const last = (test) => nodes.findLast(test);
  const input = (label) => last((n) => n.attrs['aria-label'] === label && n.tag !== 'button');
  return {
    receive, input,
    // The next request waits until the returned function is called.
    hold: () => {
      const { api } = ctx;
      let release;
      const wait = new Promise((resolve, reject) => { release = (error) => error ? reject(error) : resolve(); });
      ctx.api = async (...request) => { ctx.api = api; await api(...request); await wait; };
      return release;
    },
    open: (id) => ctx.docPane({ id, status: 'pending', metadata: {} }, undefined, {}),
    type: (label, value) => { input(label).value = value; input(label).attrs.oninput(); },
    remove: (row) => last((n) => n.attrs['aria-label'] === `Remove Line item ${row}`).attrs.onclick(),
    saveDetails: async () => {
      await last((n) => n.tag === 'button' && n.children.includes('Save')).attrs.onclick();
      return JSON.parse(JSON.stringify(requests.at(-1).body.invoice_details));
    },
    // What Save would submit. The request fails, so the editor stays as it is.
    async peek() {
      const { api } = ctx;
      ctx.api = async (...request) => { ctx.api = api; await api(...request); throw new Error('Refused'); };
      return this.save();
    },
    save: async () => {
      await last((n) => n.tag === 'button' && n.children.includes('Save')).attrs.onclick();
      // Objects from the page's own realm have other prototypes.
      const { invoice_details, invoice_field_sources } = JSON.parse(JSON.stringify(requests.at(-1).body));
      return { items: invoice_details.items, sources: invoice_field_sources };
    },
  };
}
const dates = (items) => items.map((row) => [row.description, row.service_start, row.service_end]);

test('untouched line items follow a later analysis in an open editor', async () => {
  const editor = itemEditor();
  const { receive, open } = editor;
  open('rows');
  receive(analysis(item('Power', '2026-01-01', '2026-01-31'), item('Water', '2026-01-01', '2026-01-31')));
  receive(analysis(item('Power', '2026-02-01', '2026-02-28', 2), item('Water')));
  let saved = await editor.peek();
  assert.deepEqual(dates(saved.items), [['Power', '2026-02-01', '2026-02-28'], ['Water', null, null]]);
  assert.equal(saved.sources['items.0.service_start'].page, 2);
  assert.equal(saved.sources['items.1.service_start'], null);

  receive(analysis(item('Power'), item('Water'), item('Gas')));
  saved = await editor.peek();
  assert.deepEqual(dates(saved.items), [['Power', null, null], ['Water', null, null], ['Gas', null, null]]);
  receive(analysis());
  saved = await editor.peek();
  assert.equal(saved.items, undefined, 'withdrawn rows are not saved as an empty list');
});

test('a later analysis keeps edited and removed line items, and refreshes the others', async () => {
  const editor = itemEditor();
  const { receive, open, type, remove } = editor;
  open('mixed');
  receive(analysis(item('Rent', '2026-01-01', '2026-01-31'), item('Rent', '2026-02-01', '2026-02-28'), item('Rent', '2026-03-01', '2026-03-31'), item('Heating', '2026-01-01', '2026-01-31')));
  type('Service from 1', '2026-01-15');
  type('Service through 4', '');
  remove(2);
  receive(analysis(item('Rent', '2026-01-02', '2026-01-30'), item('Rent', '2026-02-02', '2026-02-27'), item('Rent', '2026-03-02', '2026-03-30'), item('Heating')));
  const { items, sources } = await editor.peek();
  assert.deepEqual(dates(items), [['Rent', '2026-01-15', '2026-01-31'], ['Rent', '2026-03-02', '2026-03-30'], ['Heating', '2026-01-01', null]]);
  assert.equal(sources['items.0.service_end'].kind, 'manual', 'the analysis no longer prints the kept date');
  assert.equal(sources['items.0.description'].kind, 'pdf_text');
  assert.equal(sources['items.1.service_start'].kind, 'pdf_text');
  assert.equal(sources['items.2.service_start'].kind, 'manual');
  assert.equal(sources['items.2.service_end'].kind, 'manual');
});

test('a line item without a successor stays next to an edited one, without outdated evidence', async () => {
  const editor = itemEditor();
  const { receive, open, type } = editor;
  open('withdrawn');
  receive(analysis(item('Power', '2026-01-01', '2026-01-31'), item('Water', '2026-01-01', '2026-01-31'), item('Gas', '2026-01-01', '2026-01-31')));
  type('Description 1', 'Electricity');
  receive(analysis(item('Gas', '2026-03-01', '2026-03-31')));
  let { items, sources } = await editor.peek();
  assert.deepEqual(dates(items), [['Electricity', '2026-01-01', '2026-01-31'], ['Water', '2026-01-01', '2026-01-31'], ['Gas', '2026-03-01', '2026-03-31']]);
  assert.equal(sources['items.1.description'].kind, 'manual');
  assert.equal(sources['items.2.description'].kind, 'pdf_text');
  receive(analysis(item('Water', '2026-04-01', '2026-04-30'), item('Gas', '2026-03-01', '2026-03-31')));
  ({ items, sources } = await editor.peek());
  assert.deepEqual(dates(items)[1], ['Water', '2026-04-01', '2026-04-30'], 'it still follows the analysis');
  assert.equal(sources['items.1.description'].kind, 'pdf_text');
});

test('a reopened draft refreshes untouched line items and keeps the edited ones', async () => {
  const editor = itemEditor();
  const { receive, input, open, type } = editor;
  open('draft');
  receive(analysis(item('Power', '2026-01-01', '2026-01-31')));
  type('Purchase order number', 'PO-1');
  open('draft');
  receive(analysis(item('Power', '2026-02-01', '2026-02-28')));
  assert.equal(input('Purchase order number').value, 'PO-1');
  assert.deepEqual(dates((await editor.peek()).items), [['Power', '2026-02-01', '2026-02-28']]);

  open('edited');
  receive(analysis(item('Power', '2026-01-01', '2026-01-31'), item('Water', '2026-01-01', '2026-01-31')));
  type('Service from 1', '');
  open('edited');
  receive(analysis(item('Power', '2026-02-01', '2026-02-28'), item('Water')));
  const { items, sources } = await editor.peek();
  assert.deepEqual(dates(items), [['Power', null, '2026-01-31'], ['Water', null, null]]);
  assert.equal(sources['items.0.service_end'].kind, 'manual');
});

test('saved line items stay when the analysis changes', async () => {
  const editor = itemEditor();
  const { receive, open, input } = editor;
  open('stored');
  const stored = { invoice_details: { items: [{ description: 'Power', service_start: '2026-01-01', service_end: '2026-01-31' }] } };
  receive({ ...analysis(item('Power', '2026-01-01', '2026-01-31')), ...stored });
  receive({ ...analysis(item('Power', '2026-02-01', '2026-02-28')), ...stored });
  assert.equal(input('Service from 1').value, '2026-01-01');
  assert.equal((await editor.peek()).items, undefined);
});

test('line items stay while a new analysis is running', async () => {
  const editor = itemEditor();
  const { receive, open, type } = editor;
  open('running');
  receive(analysis(item('Power', '2026-01-01', '2026-01-31'), item('Water', '2026-01-01', '2026-01-31')));
  type('Description 1', 'Electricity');
  // The PDF text already gives some details.
  for (const status of ['queued', 'processing']) receive({ ...analysis(), status });
  receive({ invoice_details: {}, status: 'processing' });
  const { sources } = await editor.peek();
  assert.equal(sources['items.1.service_start'].kind, 'pdf_text');
  receive(analysis(item('Power', '2026-01-01', '2026-01-31'), item('Water', '2026-02-01', '2026-02-28')));
  assert.deepEqual(dates((await editor.peek()).items), [['Electricity', '2026-01-01', '2026-01-31'], ['Water', '2026-02-01', '2026-02-28']]);
});

test('a reordered analysis neither repeats an edited or removed line item nor borrows evidence from another one', async () => {
  const editor = itemEditor();
  const { receive, open, type, remove } = editor;
  const first = () => analysis(item('Water', '2026-01-01', '2026-01-31'), item('Power', '2026-01-01', '2026-01-31'));
  open('reordered');
  receive(first());
  type('Service from 2', '2026-01-05');
  open('reordered');
  receive(analysis(item('Power', '2026-01-01', '2026-02-15'), item('Gas', '2026-01-01', '2026-01-31')));
  const { items, sources } = await editor.peek();
  assert.deepEqual(dates(items), [['Water', '2026-01-01', '2026-01-31'], ['Power', '2026-01-05', '2026-01-31']]);
  assert.equal(sources['items.1.service_end'].kind, 'manual', 'only the gas line still prints this date');
  assert.equal(sources['items.1.description'].kind, 'pdf_text');

  open('removed');
  receive(first());
  remove(2);
  open('removed');
  receive(analysis(item('Power', '2026-01-01', '2026-01-31'), item('Water', '2026-02-01', '2026-02-28')));
  assert.deepEqual(dates((await editor.peek()).items), [['Water', '2026-02-01', '2026-02-28']]);
});

test('a removed line item does not come back in place of one with other dates', async () => {
  const editor = itemEditor();
  const { receive, open, remove } = editor;
  const [january, february] = [['Rent', '2026-01-01', '2026-01-31'], ['Rent', '2026-02-01', '2026-02-28']];
  open('rent');
  receive(analysis(item(...january), item(...february)));
  remove(1);
  receive(analysis(item('Setup'), item(...january), item(...february)));
  assert.deepEqual(dates((await editor.peek()).items), [february]);
  // The dates were read differently, so only the order tells the rows apart.
  receive(analysis(item('Setup'), item('Rent', '2026-01-02', '2026-01-30'), item('Rent', '2026-02-02', '2026-02-27')));
  assert.deepEqual(dates((await editor.peek()).items), [['Rent', '2026-02-02', '2026-02-27']]);
});

test('line items saved from an open editor no longer follow the analysis', async () => {
  for (const edit of [false, true]) {
    const { receive, open, type, save } = itemEditor();
    open('saved-open');
    receive(analysis(item('Power', '2026-01-01', '2026-01-31'), item('Water', '2026-01-01', '2026-01-31')));
    const { items } = await save();
    if (edit) type('Description 1', 'Electricity');
    receive({ ...analysis(item('Power', '2026-02-01', '2026-02-28'), item('Water', '2026-02-01', '2026-02-28')), invoice_details: { items } });
    const saved = (await save()).items;
    if (edit) assert.deepEqual(dates(saved), [['Electricity', '2026-01-01', '2026-01-31'], ['Water', '2026-01-01', '2026-01-31']]);
    else assert.equal(saved, undefined, 'nothing is left to save');
  }
});

test('an untouched line item next to an edited one follows a corrected amount', async () => {
  const editor = itemEditor();
  const { receive, open, type } = editor;
  const rows = (...list) => analysis(...list.map(([description, amount]) => ({ description: printed(description), amount: printed(amount) })));
  open('corrected');
  receive(rows(['Power', '10'], ['Water', '20'], ['Gas', '1'], ['Gas', '2']));
  type('Description 1', 'Electricity');
  receive(rows(['Setup', '5'], ['Power', '10'], ['Water', '200'], ['Gas', '3'], ['Gas', '4']));
  const { items, sources } = await editor.peek();
  assert.deepEqual(items.map((row) => [row.description, row.amount]), [['Electricity', '10'], ['Water', '200'], ['Gas', '1'], ['Gas', '2']]);
  assert.equal(sources['items.1.amount'].kind, 'pdf_text');
  assert.equal(sources['items.2.amount'].kind, 'manual', 'two rows with one description have no clear match');
});

test('identical line items keep their order when one is removed', async () => {
  const editor = itemEditor();
  const { receive, open, remove } = editor;
  const rent = (month, page) => item('Rent', `2026-0${month}-01`, `2026-0${month}-28`, page);
  open('identical');
  receive(analysis(rent(1, 1), rent(1, 2)));
  remove(1);
  receive(analysis(rent(1, 1), rent(1, 2)));
  assert.equal((await editor.peek()).sources['items.0.service_start'].page, 2);
  receive(analysis(rent(1, 1), rent(2, 2)));
  assert.deepEqual(dates((await editor.peek()).items), [['Rent', '2026-02-01', '2026-02-28']]);
});

test('an edit during the first save keeps the saved sources of the other cells', async () => {
  const { receive, open, type, remove, save } = itemEditor();
  for (const drop of [false, true]) {
    open(`during-save-${drop}`);
    receive(analysis(item('Setup'), item('Power', '2026-01-01', '2026-01-31', 2), item('Water', '2026-01-01', '2026-01-31', 2)));
    const { items, sources } = await save();
    type('Description 2', 'Electricity');
    if (drop) remove(1);
    // The server leaves out empty sources.
    const stored = Object.fromEntries(Object.entries(sources).filter(([, source]) => source));
    receive({ ...analysis(item('Setup')), invoice_details: { items }, invoice_field_sources: stored });
    const saved = await save();
    const [power, water] = drop ? [0, 1] : [1, 2];
    assert.deepEqual(saved.sources[`items.${water}.service_start`], { kind: 'pdf_text', page: 2 });
    assert.equal(saved.sources[`items.${power}.description`].kind, 'manual');
    if (!drop) assert.deepEqual(saved.sources[`items.${power}.service_start`], { kind: 'pdf_text', page: 2 });
  }
});

test('an analysis that finishes during a save does not change the submitted line items', async () => {
  const january = analysis(item('Power', '2026-01-01', '2026-01-31'), item('Water', '2026-01-01', '2026-01-31'));
  const february = analysis(item('Power', '2026-02-01', '2026-02-28'), item('Water', '2026-02-01', '2026-02-28'));
  for (const fails of [false, true]) {
    const { receive, open, type, hold, save } = itemEditor();
    open(`deferred-${fails}`);
    receive(january);
    type('Description 1', 'Electricity');
    const release = hold();
    const saving = save();
    receive(february);
    release(fails && new Error('offline'));
    const { items } = await saving;
    // A response from before the save can arrive late.
    receive(february);
    if (!fails) receive({ ...february, invoice_details: { items } });
    type('Purchase order number', 'PO-1');
    const expected = fails ? ['Water', '2026-02-01', '2026-02-28'] : ['Water', '2026-01-01', '2026-01-31'];
    assert.deepEqual(dates((await save()).items)[1], expected);
  }
});

test('after a failed save, line items follow the analysis that finished meanwhile', async () => {
  const { receive, open, hold, save } = itemEditor();
  open('failed');
  receive(analysis(item('Power', '2026-01-01', '2026-01-31')));
  const release = hold();
  const saving = save();
  receive(analysis(item('Power', '2026-02-01', '2026-02-28')));
  release(new Error('offline'));
  await saving;
  assert.deepEqual(dates((await save()).items), [['Power', '2026-02-01', '2026-02-28']]);
});

test('an account is matched by its IBAN, not by its bank', async () => {
  const { receive, open, type, saveDetails } = itemEditor();
  const accounts = (...list) => ({ invoice_details: {}, invoice_detail_suggestions: { details: { fields: {},
    accounts: list.map(([bank, iban, reference]) => ({ bank_name: printed(bank), iban: printed(iban), reference: printed(reference) })) } } });
  open('accounts');
  receive(accounts(['First', 'AT1', 'a'], ['Second', 'AT2', 'b'], ['Third', 'AT3', 'c']));
  type('Payment reference 1', 'x');
  receive(accounts(['First', 'AT1', 'a'], ['Second', 'AT9', 'b'], ['Third', 'AT3', 'd']));
  const saved = (await saveDetails()).accounts;
  assert.deepEqual(saved.map((row) => [row.iban, row.reference]), [['AT1', 'x'], ['AT2', 'b'], ['AT3', 'd']]);
});

test('nothing is saved from the form while an answer about the type is saved', async () => {
  for (const status of ['pending', 'accepted']) {
    const { ctx, nodes, requests } = harness();
    const said = [];
    ctx.toast = (message) => said.push(message);
    ctx.fail = (error) => said.push(error.message);
    const waiting = [];
    ctx.api = (method, url, body) => new Promise((done) => { requests.push({ method, url, body }); waiting.push(done); });
    ctx.docPane({ id: 'doc', type: 'invoice', status, provider: 'local', date: '', metadata: {}, type_check: { state: 'asked', signs: [] } }, undefined, {});
    const press = (label) => nodes.filter((node) => node.tag === 'button' && node.children.includes(label)).at(-1).attrs.onclick();
    const answer = press('Credit note');
    await press('Save');
    assert.deepEqual(requests.map((request) => request.method), ['POST']);
    waiting.shift()();
    await answer;
    // The other way round, the answer waits for the save.
    const save = press('Save');
    await new Promise(setImmediate);
    await press('Credit note');
    assert.deepEqual(requests.map((request) => request.method), ['POST', 'PATCH']);
    waiting.shift()();
    await save;
    assert.match(said.join(' '), /still saving.*finish saving/);
  }
});

test('a form that stays open after the answer saves the answered type', async () => {
  for (const status of ['pending', 'accepted']) {
    const { ctx, nodes, requests } = harness();
    ctx.reload = async () => { throw new Error('offline'); };
    ctx.fail = () => {};
    ctx.docPane({ id: 'doc', type: 'invoice', status, provider: 'local', date: '', metadata: {}, type_check: { state: 'asked', signs: [] } }, undefined, {});
    const press = (label) => nodes.filter((node) => node.tag === 'button' && node.children.includes(label)).at(-1).attrs.onclick();
    await press('Credit note');
    await press('Save');
    assert.equal(requests.at(-1).method, 'PATCH');
    assert.equal(requests.at(-1).body.type, 'refund');
  }
});

test('the Inbox asks only one of the two questions about a credit note', () => {
  const { ctx } = harness();
  const text = (node) => typeof node === 'object' && node ? (node.children ?? []).flat(Infinity).map(text).join('') : String(node ?? '');
  const shown = (type_check) => {
    const pane = ctx.docPane({ id: `doc ${type_check?.state}`, type: 'invoice', amount: '-5', status: 'pending', provider: 'local', date: '', metadata: {}, type_check }, undefined, {});
    const all = text(pane);
    return ['Invoice or credit note?', 'Is this a credit note?'].map((question) => all.split(question).length - 1);
  };
  assert.deepEqual(shown(undefined), [0, 1]);
  assert.deepEqual(shown({ state: 'asked', signs: [{ kind: 'heading', page: 1, text: 'Gutschrift' }] }), [1, 0]);
  assert.deepEqual(shown({ state: 'answered' }), [0, 0]);
});

const box = (text, values = {}) => ({ text, values, region: [0.1, 0.1, 0.2, 0.2] });

test('a value picked from the page counts as typed, keeps its place and can be undone', async () => {
  const { ctx, requests, status } = harness();
  const doc = { id: 'pick', provider: 'scan', type: 'invoice', status: 'pending', vendor: '', invoice_id: '', date: '2026-12-01', amount: null };
  const review = {};
  ctx.docPane(doc, null, review);
  const { picker } = ctx;
  const value = (name) => picker.targets.get(name).value();

  picker.use('date', box('Alpenstrom GmbH'), 1);
  assert.equal(value('date'), '2026-12-01');
  assert.match(status.at(-1), /is not a date, so .* did not change/);
  assert.equal(picker.undo, null);

  picker.use('date', box('17. Dezember 2026', { date: '2026-12-17' }), 2);
  assert.equal(value('date'), '2026-12-17');
  assert.equal(picker.targets.get('date').evidence().page, 2);
  picker.undo();
  assert.equal(value('date'), '2026-12-01');
  assert.equal(picker.undo, null);

  picker.use('due_date', box('31.12.2026', { date: '2026-12-31' }), 1);
  picker.undo();
  assert.equal(value('due_date'), '');

  // Undo must not lose what was typed after the pick.
  picker.use('invoice_id', box('RE-7'), 1);
  const { input } = picker.targets.get('invoice_id');
  input.value = 'RE-77';
  input.input();
  assert.equal(picker.undo, null);

  picker.use('vendor_phone', box('Bahnhofstraße 12'), 1);
  assert.equal(value('vendor_phone'), '');

  picker.use('amount', box('1.542,00', { amount: '1542.00' }), 1);
  await ctx.acceptInboxInvoice(doc, review);
  const saved = requests.find(({ method }) => method === 'PATCH')?.body;
  assert.equal(saved?.invoice_details.fields.total, '1542.00');
  assert.equal(saved?.invoice_id, 'RE-77');
  assert.equal(saved?.date, '2026-12-01');
  assert.equal(saved?.invoice_field_sources.amount.kind, 'manual');
});

test('a click on one of several equal values says which one it was', async () => {
  const { ctx, requests } = harness();
  const doc = { id: 'nth', provider: 'scan', type: 'invoice', status: 'pending', vendor: '', invoice_id: '', date: '', amount: null };
  const review = {};
  ctx.docPane(doc, null, review);
  const at = (text, left, top, amount) => ({ text, values: { amount }, region: [left, top, left + 0.1, top + 0.02] });
  const boxes = [at('50,00', 0.8, 0.5, '50.00'), at('50.0', 0.8, 0.101, '50.0'), at('50,00', 0.2, 0.1, '50.00'), at('7,00', 0.8, 0.3, '7.00')];
  ctx.picker.use('amount', boxes[1], 2, boxes);
  ctx.picker.use('due_date', { ...boxes[3], text: '31.12.2026', values: { date: '2026-12-31' } }, 1, boxes);
  const due = ctx.picker.targets.get('due_date').input;
  due.value = '2026-12-30';
  due.input?.();
  due.attrs.oninput?.();
  await ctx.acceptInboxInvoice(doc, review);
  const saved = requests.find(({ method }) => method === 'PATCH').body;
  assert.deepEqual(JSON.parse(JSON.stringify(saved.invoice_picks)), { amount: { page: 2, nth: 1, of: 3 } });
  assert.equal(saved.invoice_field_sources['fields.due_date'].kind, 'manual');
});

test('a value from the place on earlier invoices says so, and a contradiction leaves the choice', async () => {
  const { ctx, nodes, requests, receive } = harness();
  const text = (node) => typeof node === 'object' && node ? node.children.flat(Infinity).map(text).join('') : String(node ?? '');
  const doc = { id: 'places', provider: 'email', type: 'invoice', status: 'pending', vendor: 'Muster', vendor_id: 'v1', invoice_id: '', date: '2027-01-02', amount: null };
  const review = {};
  const pane = ctx.docPane(doc, null, review);
  const printed = (value) => ({ value, evidence: { page: 1 } });
  const remembered = (value) => ({ ...printed(value), remembered: true });
  receive({ invoice_suggestions: { invoice_id: remembered('RE-5'), currency: printed('EUR') },
    invoice_detail_suggestions: { details: { fields: { payment_method: { value: 'transfer', vendor: true } } } },
    differing_places: { date: [printed('2026-12-01'), remembered('2026-12-15')], amount: [printed('99'), remembered('88.2')],
      'fields.service_start': [printed('2026-11-01'), remembered('2026-12-01')], 'fields.service_end': [printed('2026-11-30'), remembered('2026-12-31')] } });
  const value = (name) => ctx.picker.targets.get(name).value();
  assert.deepEqual(['invoice_id', 'amount', 'service_start', 'date'].map(value), ['RE-5', '', '', ''], 'the day it arrived is no answer');
  assert.match(text(pane), /Learned/);
  assert.match(text(pane), /Page 1 shows 99\. Use it.*shows, where earlier invoices of this vendor have it, 88\.2\. Use it/);
  const use = (label) => nodes.findLast((node) => node.attrs?.['aria-label'] === label).attrs.onclick();
  use('Use printed value 2026-12-01 for Date');
  use('Use remembered value 88.2 for Invoice total');
  use('Use remembered value 2026-12-01 for Service from');
  assert.deepEqual(['amount', 'service_start', 'service_end'].map(value), ['88.2', '2026-12-01', '2026-12-31']);
  await ctx.acceptInboxInvoice(doc, review);
  const saved = JSON.parse(JSON.stringify(requests.find(({ method }) => method === 'PATCH').body));
  for (const name of ['invoice_id', 'amount', 'fields.service_end']) assert.deepEqual(saved.invoice_field_sources[name], { kind: 'remembered', page: 1 });
  assert.deepEqual(saved.invoice_picks, {});
});

test('the box of a field is the one at its place, not another with the same value', () => {
  const { ctx } = harness();
  const target = (value, evidence) => ({ kind: 'amount', value: () => value, evidence: () => evidence });
  const first = { ...box('100,00', { amount: '100.00' }), region: [0.8, 0.1, 0.9, 0.12] };
  const second = { ...box('100,00', { amount: '100.00' }), region: [0.8, 0.5, 0.9, 0.52] };
  const find = (...args) => ctx.boxOfField(target(...args), 1, [first, second]);
  assert.equal(find('100', { page: 1, region: [0.7, 0.49, 1, 0.53] }), second);
  assert.equal(find('100', { page: 1 }), first);
  // A typed value has no place, but can be on the page.
  assert.equal(find('100', null), first);
  assert.equal(find('100', { page: 2 }), null);
  assert.equal(find('101', { page: 1 }), null);
  assert.equal(find('', { page: 1 }), null);
});

test('how an invoice is paid is filled in, saved and left out of credit notes', async () => {
  const { ctx, nodes, requests, receive } = harness();
  const choice = () => nodes.findLast((n) => n.attrs['aria-label'] === 'How it is paid' && n.tag !== 'div');
  const result = { invoice_details: {}, invoice_detail_suggestions: { details: { fields: { payment_method: { value: 'direct_debit', evidence: { page: 1 } } } } } };
  ctx.docPane({ id: 'debit', status: 'pending', type: 'invoice', metadata: {} }, undefined, {});
  receive(result);
  assert.equal(choice().value, 'direct_debit');
  await nodes.findLast((n) => n.children.includes('Save')).attrs.onclick();
  assert.equal(requests.at(-1).body.invoice_details.fields.payment_method, 'direct_debit');
  ctx.docPane({ id: 'credit', status: 'pending', type: 'refund', metadata: {} }, undefined, {});
  receive(result);
  assert.equal(choice().value, '');
});

/** An open invoice of a vendor, with what the server says about the usual way to pay. */
function paidBy(vendor, data, doc = {}) {
  const app = harness();
  const { ctx, nodes, requests } = app;
  const text = (node) => typeof node === 'object' && node ? node.children.flat(Infinity).map(text).join('') : String(node ?? '');
  ctx.S.vendors = [{ id: 'v1', name: 'Stadtwerke', ...vendor }];
  const draw = () => {
    ctx.docPane({ id: 'debit', status: 'pending', type: 'invoice', vendor_id: 'v1', metadata: {}, ...doc }, undefined, {});
    app.receive({ invoice_details: {}, ...data });
  };
  draw();
  const choice = () => nodes.findLast((n) => n.attrs['aria-label'] === 'How it is paid' && n.tag === 'select');
  return { ...app, draw, choice, note: () => text(nodes.findLast((n) => n.attrs.class === 'suggestion usual-payment')),
    source: () => nodes.findLast((n) => n.attrs['data-field-source'])?.attrs['data-field-source'],
    choose(value) { choice().value = value; choice().attrs.oninput(); },
    button: (label) => nodes.findLast((n) => n.tag === 'button' && n.children.includes(label)),
    saved: () => requests.findLast(({ url }) => url === '/api/documents/debit').body };
}
const usual = (method, state, more) => ({ usual_payment: { method, state, document: null, words: '', ...more } });

test('a new invoice starts with the usual way of its vendor and says so', async () => {
  const app = paidBy({ usual_payment: 'direct_debit' }, { ...usual('direct_debit', 'used'),
    invoice_detail_suggestions: { details: { fields: { payment_method: { value: 'direct_debit', vendor: true } } } } });
  assert.equal(app.choice().value, 'direct_debit');
  assert.equal(app.source(), 'vendor');
  assert.equal(app.note(), '');
  await app.button('Save').attrs.onclick();
  assert.equal(app.saved().invoice_details.fields.payment_method, 'direct_debit');
  assert.deepEqual({ ...app.saved().invoice_field_sources['fields.payment_method'] }, { kind: 'vendor' });
});

test('an invoice that says something else stays open and names both', async () => {
  const app = paidBy({ usual_payment: 'direct_debit' }, usual('direct_debit', 'differs', { document: 'transfer', words: 'Bitte überweisen' }));
  assert.equal(app.choice().value, '');
  assert.match(app.note(), /Stadtwerke: Direct debit.*Transfer.*“Bitte überweisen”/);
  // Saved like this, a later default does not change it.
  await app.button('Save').attrs.onclick();
  assert.equal(app.saved().invoice_details.fields.payment_method, null);
  for (const [state, document, words] of [['differs', 'open', /still expects money/], ['differs', 'other', /another way/], ['unread', null, /could not read/]]) {
    assert.match(paidBy({ usual_payment: 'paid' }, usual('paid', state, { document })).note(), words);
  }
  // Nobody pays a credit note.
  assert.equal(paidBy({ usual_payment: 'paid' }, usual('paid', 'unread'), { type: 'refund' }).note(), '');
});

test('an empty choice is only saved if the person could see what the document says', async () => {
  for (const [data, doc] of [[{ invoice_text_pending: true }, {}], [{ text_pending: true }, {}], [{}, { vendor_id: null }], [{}, { type: 'refund' }]]) {
    const app = paidBy({}, data, doc);
    await app.button('Save').attrs.onclick();
    assert.equal(app.saved().invoice_details.fields, undefined);
  }
});

test('a corrected invoice offers to remember the choice, and never does it alone', async () => {
  const app = paidBy({ usual_payment: 'transfer' }, {});
  app.ctx.reload = async () => { app.ctx.S.vendors = [{ id: 'v1', name: 'Stadtwerke', usual_payment: 'direct_debit' }]; };
  app.choose('direct_debit');
  assert.match(app.note(), /Stadtwerke.*“Direct debit” instead of “Transfer”/);
  assert.equal(app.requests.length, 0);
  await app.button('Remember').attrs.onclick();
  assert.deepEqual(JSON.parse(JSON.stringify(app.requests)), [{ method: 'PATCH', url: '/api/vendors/v1',
    body: { usual_payment: 'direct_debit', expected: { usual_payment: 'transfer' } } }]);
  assert.equal(app.note(), '');
  assert.equal(app.choice().value, 'direct_debit');
  app.choose('paid');
  assert.match(app.note(), /“Already paid” instead of “Direct debit”/);
  app.choose('');
  assert.equal(app.note(), '');
  // The reason from before the vendor got another default is out of date.
  const stale = paidBy({ usual_payment: 'transfer' }, usual('transfer', 'differs', { document: 'other' }));
  stale.ctx.reload = async () => { stale.ctx.S.vendors = app.ctx.S.vendors; };
  stale.choose('direct_debit');
  await stale.button('Remember').attrs.onclick();
  stale.choose('');
  assert.equal(stale.note(), '');
});

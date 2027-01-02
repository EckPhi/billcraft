const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const inbox = require('./inbox-harness.cjs');

const source = fs.readFileSync('web/app.js', 'utf8');
const part = (start, end) => source.slice(source.indexOf(start), source.indexOf(end, source.indexOf(start)));
const walk = (node) => node && typeof node === 'object' ? [node, ...node.children.flatMap(walk)] : [];
const text = (node) => node && typeof node === 'object' ? node.children.map(text).join('') : String(node ?? '');
const button = (note, label) => walk(note).find((node) => node.tag === 'button' && text(node) === label);

function harness(found, { editor = true } = {}) {
  const calls = [], modals = [];
  const context = vm.createContext({ ...require('./language.cjs'),
    S: { docs: [], integrations: [{ id: 'mail', name: 'Work mail' }] }, currentOrg: 'org', TYPE_LABELS: { invoice: 'Invoice' }, can: () => editor,
    h: (tag, attrs, ...children) => ({ tag, attrs: attrs || {}, children: children.flat(Infinity), replaceChildren(...items) { this.children = items; }, remove() { this.gone = true; } }),
    providerLabel: (doc) => doc.provider, fmtDate: (date) => date, fmtTime: (time) => time, money: (doc) => `${doc.amount} ${doc.currency}`,
    toast: (message) => calls.push(message), fail: (error) => calls.push(`failed: ${error.message}`), render: () => calls.push('render'), modal: (...args) => modals.push(args), async reload() {},
    async api(method, path, body) { if (method === 'GET') return found; calls.push(JSON.parse(JSON.stringify([method, path, body]))); },
  });
  vm.runInContext(part('/** The documents that seem to be the same invoice.', '/** Why BillCraft is not sure'), context);
  vm.runInContext(part('function sameInvoiceNote(', 'function invoiceSourcePatch('), context);
  return { context, calls, modals };
}
const doc = (id, extra) => ({ id, vendor: 'Acme', type: 'invoice', number: 'RE-1', date: '2026-12-01', total: 119, currency: 'EUR', file: '', provider: 'portal', created_at: 'today', sent: [], ...extra });
const found = () => ({ document: doc('b', { integration_id: 'mail', total: 95 }), others: [doc('a', { sent: ['Archive', 'the ERP'] })] });
const shown = async (context, d = { id: 'b', same_invoice: { with: ['a'] } }, before = () => {}) => {
  const note = context.sameInvoiceNote(d, before);
  await new Promise(setImmediate);
  return note;
};

test('the question shows both documents, what differs and where one was sent', async () => {
  const { context, modals } = harness(found());
  const note = await shown(context);
  assert.match(text(note), /Is this the same invoice\?.*Work mail.*portal/);
  assert.match(text(note), /Different: total\./);
  assert.match(text(note), /The other document was already sent to Archive, the ERP\./);
  assert.doesNotMatch(text(note), /This document was already sent/);
  button(note, 'Show both PDFs').attrs.onclick();
  assert.deepEqual(walk(modals[0][1]).filter((node) => node.tag === 'iframe').map((node) => node.attrs.src.split('#')[0]), ['/api/documents/b/pdf', '/api/documents/a/pdf']);
});

test('each answer is saved for this pair, after the form was held', async () => {
  for (const [label, answer] of [['Keep only this one', 'keep_this'], ['Keep only the other one', 'keep_other'], ['They are different invoices', 'different']]) {
    const { context, calls } = harness(found());
    const note = await shown(context, undefined, () => { calls.push('held'); return () => calls.push('released'); });
    await button(note, label).attrs.onclick();
    assert.deepEqual(calls[1], ['POST', '/api/documents/b/same-invoice', { other: 'a', answer }]);
    assert.deepEqual([calls[0], calls.at(-2), calls.at(-1)], ['held', 'render', 'released']);
  }
});

test('unsaved entries stop the answer', async () => {
  const { context, calls } = harness(found());
  const note = await shown(context, undefined, () => { throw new Error('Save first'); });
  await button(note, 'Keep only this one').attrs.onclick();
  assert.deepEqual(calls, ['failed: Save first']);
});

test('the first document shows the question too, and readers cannot answer', async () => {
  const { context } = harness(found(), { editor: false });
  assert.equal(context.sameInvoiceNote({ id: 'a' }), null);
  context.S.docs = [{ id: 'b', same_invoice: { with: ['a'] } }];
  const note = await shown(context, { id: 'a' });
  assert.match(text(note), /The other document waits for your answer/);
  assert.equal(button(note, 'Keep only this one'), undefined);
  context.S.docs[0].deleted_at = 'now';
  assert.equal(context.sameInvoiceNote({ id: 'a' }), null);
});

test('the Inbox marks both documents', async () => {
  const app = inbox.harness();
  const pending = (id, extra) => ({ id, invoice_id: id, date: '2026-12-27', status: 'pending', provider: 'scan', vendor_id: 'v1', ...extra });
  app.S.docs = [pending('a'), pending('b', { same_invoice: { with: ['a'] } }), pending('c')];
  app.ctx.render();
  assert.equal(inbox.text(app.page()).match(/May be the same invoice as another document/g).length, 2);
});

test('an invoice that waits for the answer stays in the Inbox', async () => {
  const notices = [];
  const context = vm.createContext({ ...require('./language.cjs'),
    S: { ui: { inboxInvoiceDrafts: new Map() } }, currentOrg: 'org', paymentDrafts: new Map(), async reload() {}, render() {},
    toast: (message) => notices.push(message), api: async () => ({ ok: true, asked: ['b'] }),
  });
  vm.runInContext(part('async function acceptInboxInvoice(', 'const notAnInvoice'), context);
  await context.acceptInboxInvoice({ id: 'b' }, null);
  assert.equal(notices.length, 1);
  assert.match(notices[0], /may already have this invoice/);
});

test('Accept in the list opens an invoice that is not complete', async () => {
  const notices = [], requests = [];
  let opened = 0;
  const context = vm.createContext({ ...require('./language.cjs'),
    S: { ui: { inboxInvoiceDrafts: new Map() } }, currentOrg: 'org', paymentDrafts: new Map(), async reload() {}, render() {},
    toast: (message) => notices.push(message), api: async (...request) => requests.push(request),
  });
  vm.runInContext(part('async function acceptInboxInvoice(', 'const notAnInvoice'), context);
  await context.acceptInboxInvoice({ id: 'b', missing: ['payment'] }, null, () => { opened += 1; });
  assert.deepEqual([requests.length, opened], [0, 1]);
  assert.match(notices[0], /Check the values/);
  await context.acceptInboxInvoice({ id: 'b', missing: [] }, null, () => { opened += 1; });
  assert.deepEqual([requests.length, opened], [1, 1]);
});

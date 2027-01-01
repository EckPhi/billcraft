const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

const source = fs.readFileSync('web/app.js', 'utf8');
const part = (start, end) => source.slice(source.indexOf(start), source.indexOf(end, source.indexOf(start)));
const walk = (node) => node && typeof node === 'object' ? [node, ...node.children.flatMap(walk)] : [];
const text = (node) => node && typeof node === 'object' ? node.children.map(text).join('') : String(node ?? '');

function harness() {
  const calls = [], pages = [];
  const context = vm.createContext({ ...require('./language.cjs'),
    h: (tag, attrs, ...children) => ({ tag, attrs: attrs || {}, children: children.flat(Infinity) }),
    currentOrg: 'org', toast: (message) => calls.push(message), fail: (error) => { throw error; }, render: () => calls.push('render'),
    async api(...request) { calls.push(request); }, async reload() {}, paymentSource: (doc, evidence) => pages.push(evidence),
  });
  vm.runInContext(part('function typeCheckNote(', 'function invoiceSourcePatch('), context);
  vm.runInContext(part('function typeCheckSummary(', 'function issueList('), context);
  return { context, calls, pages };
}
const asked = (signs) => ({ id: 'd', type: 'invoice', type_check: { state: 'asked', signs } });
const button = (note, label) => walk(note).find((node) => node.tag === 'button' && text(node) === label);

test('the question shows the words and the page, and saves the answer', async () => {
  const { context, calls, pages } = harness();
  const note = context.typeCheckNote(asked([{ kind: 'heading', page: 1, text: 'Gutschrift Nr. 12' }, { kind: 'negative_total', page: null, text: '-5.00' }, { kind: 'e_invoice', page: null, text: '' }]), () => { calls.push('kept'); });
  assert.match(text(note), /Invoice or credit note\?.*The document says “Gutschrift Nr. 12”.*negative: “-5.00”.*e-invoice data says/);
  button(note, 'Page 1').attrs.onclick();
  assert.equal(pages[0].quote, 'Gutschrift Nr. 12');
  await button(note, 'Credit note').attrs.onclick();
  assert.equal(calls[0], 'kept');
  assert.equal(calls[1].slice(0, 2).join(' '), 'POST /api/documents/d/type');
  assert.equal(calls[1][2].type, 'refund');
  await button(note, 'Invoice').attrs.onclick();
  assert.ok(calls.some((call) => call[2]?.type === 'invoice'));
});

test('unsaved entries stop the answer', async () => {
  const { context, calls } = harness();
  const problems = [];
  context.fail = (error) => problems.push(error.message);
  const note = context.typeCheckNote(asked([]), () => { throw new Error('Save first'); });
  await button(note, 'Invoice').attrs.onclick();
  assert.deepEqual([problems.length, calls.length], [1, 0]);
});

test('the form is held until the answer is saved and drawn', async () => {
  const { context, calls } = harness();
  const note = context.typeCheckNote(asked([]), () => { calls.push('held'); return (type) => calls.push(`released ${type}`); });
  await button(note, 'Credit note').attrs.onclick();
  assert.deepEqual(calls.map((call) => Array.isArray(call) ? call[0] : call), ['held', 'POST', 'Saved as a credit note', 'render', 'released refund']);
  context.api = async () => { throw new Error('offline'); };
  context.fail = () => calls.push('failed');
  calls.length = 0;
  await button(note, 'Credit note').attrs.onclick();
  assert.deepEqual(calls, ['held', 'failed', 'released undefined']);
});

test('only an open question asks, and a missing check is named', () => {
  const { context } = harness();
  for (const doc of [{ type: 'invoice' }, { type: 'invoice', type_check: { state: 'answered' } }, { ...asked([]), type: 'refund' }]) assert.equal(context.typeCheckNote(doc), null);
  assert.match(text(context.typeCheckNote({ type: 'invoice', type_check: { state: 'unread' } })), /did not check whether this is a credit note/);
});

test('the check of older documents says what it found', () => {
  const { context } = harness();
  assert.equal(context.typeCheckSummary({ checked: 3, questions: 1, unread: 0 }), '3 documents checked, 1 may be a credit note');
  assert.equal(context.typeCheckSummary({ checked: 0, questions: 0, unread: 2 }), 'There is nothing left to check. 2 documents could not be read completely');
});

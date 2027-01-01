const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

const source = fs.readFileSync('web/app.js', 'utf8');
const h = (tag, attrs = {}, ...children) => {
  const listeners = {};
  return { tag, ...attrs, children: children.flat(9).filter((child) => child != null && child !== false), addEventListener: (name, fn) => { listeners[name] = fn; }, fire: (name) => listeners[name]?.() };
};
const text = (node) => typeof node === 'object' ? node.children.map(text).join('') : String(node);
const context = vm.createContext({ ...require('./language.cjs'),
  h,
  sel: (value) => h('select', { value }),
  field: (label, input) => h('div', {}, label, input),
  checkbox: (label, checked) => Object.assign(h('label', {}, label), { input: h('input', { type: 'checkbox', checked }) }),
});
vm.runInContext(source.slice(source.indexOf('function testInvoicesForm('), source.indexOf('// Form parts for an integration; returns')), context);

test('new test invoices stay in BillCraft', () => {
  const [, collect] = context.testInvoicesForm({});
  const { config } = collect();
  assert.equal(config.allow_export, false);
  assert.equal(config.count, 5);
  assert.equal(config.content, 'single');
});

test('saved settings come back unchanged, and only the settings of the choice show', () => {
  const saved = { content: 'series', language: 'de', files: 'scan', arrival: 'accepted', count: 7, credit_notes: false, months: 9, missing: true, twice: true, expensive: true, allow_export: true };
  const [els, collect] = context.testInvoicesForm(saved);
  assert.deepEqual({ ...collect().config }, saved);
  const [, make, single, series] = els;
  assert.deepEqual([single.hidden, series.hidden], [true, false]);
  const select = make.children.find((child) => child.tag === 'select');
  select.value = 'single';
  select.fire('change');
  assert.deepEqual([single.hidden, series.hidden], [false, true]);
});

test('the result names each value that was not read correctly', () => {
  const row = { id: 'a', number: 'R1', vendor: 'V', layout: 'band', state: 'read', fields: [
    { field: 'vendor', expected: 'V', read: 'V', correct: true },
    { field: 'type', expected: 'credit_note', read: 'invoice', correct: false },
    { field: 'due_date', expected: '2026-12-31', read: null, correct: false },
  ] };
  const waiting = { ...row, id: 'b', state: 'waiting', fields: [] };
  const shown = context.testResultsContent({ invoices: [row, waiting], total: 2 }).filter(Boolean).map(text).join(' ');
  assert.match(shown, /1 of 3 values read correctly/);
  assert.match(shown, /Type: read Invoice, printed Credit note/);
  assert.match(shown, /Due date: not found, printed 2026-12-31/);
  assert.match(shown, /Waiting for the text/);
  assert.match(text(context.testResultsContent({ invoices: [], total: 0 })[0]), /No test invoices yet/);
});

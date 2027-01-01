const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

const source = fs.readFileSync('web/app.js', 'utf8');
const start = source.indexOf('// Why an invoice is in the search results');
const end = source.indexOf('// Filter the list by tags, by a group');
assert.ok(start >= 0 && end > start);
const app = vm.createContext({ ...require('./language.cjs'), h: (tag, attrs, ...children) => ({ tag, attrs, children }) });
vm.runInContext(source.slice(start, end), app);

test('an invoice that only matches in its PDF shows the words around the match', () => {
  const shown = app.searchExcerpt({ before: '…Meter ', found: '12 345', after: ' kWh…' });
  assert.equal(shown.children.map((child) => child.children?.join('') ?? child).join(''), 'In the PDF: …Meter 12 345 kWh…');
  assert.deepEqual([...shown.children[2].children], ['12 345']);
  assert.equal(app.searchExcerpt(undefined), null);
});

test('the list says what a search could not look at', () => {
  const gaps = (waiting, unread) => app.searchGaps({ fields_only: false, waiting, unread });
  assert.equal(app.searchGaps(undefined), null);
  assert.equal(gaps(0, 0), null);
  assert.equal(gaps(1, 0), '1 more invoice has a PDF that is not read yet. Search finds them only by details such as vendor, number or amount.');
  assert.match(gaps(3, 2), /^3 more invoices have PDFs that are not read yet\. 2 more invoices have PDFs that could not be read completely\./);
  assert.match(app.searchGaps({ fields_only: true, waiting: 0, unread: 0 }), /at least 3/);
});

test('the results are updated once more PDFs are read, and not under an open invoice or another page', async () => {
  const from = source.indexOf('// Looks again while the texts');
  const part = source.slice(from, source.indexOf('function invoicesView()', from));
  const old = { total: 0, pdf_search: { waiting: 1 } };
  const now = { total: 1, pdf_search: { waiting: 0 } };
  for (const [selected, reply, drawn, open = 'invoices'] of [[null, now, 1], [null, old, 0], ['a', now, 0], [null, now, 0, 'settings']]) {
    const page = vm.createContext({ ...require('./language.cjs'),
      currentOrg: 'org', invoiceResults: { key: 'org\n{"search":"meter"}', data: old }, S: { ui: { selected } },
      invoiceQuery: () => ({ search: 'meter' }), api: async () => reply, document: {}, $: () => null, parts: () => [open],
      drawn: 0, renderInPlace() {}, renderWithSearchFocus() { page.drawn += 1; },
    });
    vm.runInContext(part, page);
    await page.refreshSearch();
    assert.equal(page.drawn, drawn);
    assert.equal(page.invoiceResults.data, drawn ? reply : old);
  }
});

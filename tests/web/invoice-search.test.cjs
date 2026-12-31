const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

const source = fs.readFileSync('web/app.js', 'utf8');
const start = source.indexOf('// Why an invoice is in the search results');
const end = source.indexOf('// Filter the list by tags, by a group');
assert.ok(start >= 0 && end > start);
const app = vm.createContext({ h: (tag, attrs, ...children) => ({ tag, attrs, children }) });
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

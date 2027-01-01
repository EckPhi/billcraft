const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

const source = fs.readFileSync('web/app.js', 'utf8');
const walk = (node) => Array.isArray(node) ? node.flatMap(walk) : node && typeof node === 'object' ? [node, ...node.children.flatMap(walk)] : [];
const h = (tag, attrs = {}, ...children) => ({ tag, attrs: attrs || {}, isConnected: true, children: children.flat(Infinity),
  replaceChildren(...nodes) { this.children = nodes.flat(Infinity); } });
const text = (tree) => walk(tree).flatMap((node) => node.children.filter((child) => typeof child === 'string')).join(' ');
const eur = (amount) => ({ amount, currency: 'EUR', scale: 2 });
const item = (extra) => ({ document: 'd1', status: 'accepted', number: 'R-1', url: null, named: false, assigned: null, ...extra });
const view = (extra) => ({ kind: 'credit_note', named: null, matches: 0, items: [], ...extra });

function harness(answer) {
  const opened = [], calls = [];
  const context = vm.createContext({ ...require('./language.cjs'), h, S: { ui: {} }, currentOrg: 'org', field: (label, input) => h('div', {}, label, input), queueMicrotask,
    api: async (method, path) => { calls.push(path); return answer; }, goToInvoices: (filters) => opened.push(filters) });
  const cut = (from, to) => source.slice(source.indexOf(from), source.indexOf(to, source.indexOf(from)));
  vm.runInContext(cut('const erpMoney =', '\n') + '\n' + cut('function creditLinksContent', '\nfunction erpBank()'), context);
  return { context, opened, calls };
}

test('a link says whether the document names it or the ERP assigned it', () => {
  const { context } = harness();
  const shown = (extra) => text(context.creditLinksContent(view(extra)));
  assert.match(shown({ named: 'R-1', matches: 1, items: [item({ named: true })] }), /Named in the document.*R-1/);
  assert.doesNotMatch(shown({ named: 'R-1', matches: 1, items: [item({ named: true })] }), /ERP|not linked/);
  const both = shown({ named: 'R-1', matches: 1, items: [item({ named: true, assigned: eur('40.00') }), item({ document: null, status: null, number: 'R-2', assigned: eur('60.00'), url: 'https://erp.example/2' })] });
  assert.match(both, /Named in the document.*Assigned in the ERP.*R-1.*40\.00 EUR.*Assigned in the ERP.*R-2.*60\.00 EUR.*Not linked to a document in BillCraft.*Open in ERP/);
  assert.match(text(context.creditLinksContent(view({ kind: 'invoice', items: [item({ named: true })] }))), /Named in the credit note/);
});

test('a number without a single invoice is only a number', () => {
  const { context } = harness();
  const shown = (matches) => text(context.creditLinksContent(view({ named: 'R-9', matches })));
  assert.match(shown(0), /names the invoice R-9.*no invoice/);
  assert.match(shown(3), /names the invoice R-9.*3 invoices/);
  // The ERP has the named invoice.
  assert.doesNotMatch(text(context.creditLinksContent(view({ named: 'R-9', items: [item({ document: null, number: 'R-9', named: true, assigned: eur('1.00') })] }))), /names the invoice/);
});

test('links open an accepted invoice, and one in the Inbox', () => {
  const { context, opened } = harness();
  const [open] = walk(context.creditLinksContent(view({ items: [item()] }))).filter((node) => node.tag === 'button');
  open.attrs.onclick();
  assert.equal(context.S.ui.selected, 'd1');
  assert.equal(opened[0].search, 'R-1');
  const [link] = walk(context.creditLinksContent(view({ items: [item({ status: 'pending' })] }))).filter((node) => node.tag === 'a');
  assert.equal(link.attrs.href, '#/open/org/inbox/d1');
  assert.match(text(context.creditLinksContent(view({ items: [item({ status: 'ignored' })] }))), /Ignored in BillCraft/);
});

test('the panel stays hidden without any link', async () => {
  for (const [answer, hidden] of [[null, true], [view(), true], [view({ kind: 'invoice' }), true], [view({ named: 'R-9' }), false], [view({ items: [item({ named: true })] }), false]]) {
    const { context, calls } = harness(answer);
    const panel = context.creditLinksLine('a b');
    for (let round = 0; round < 4; round++) await new Promise(setImmediate);
    assert.deepEqual(calls, ['/api/credit-links/a%20b']);
    assert.equal(panel.hidden ?? panel.attrs.hidden, hidden);
  }
});

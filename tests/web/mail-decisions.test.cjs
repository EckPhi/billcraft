const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

test('remembered decisions are shown at the vendor and can be removed', async () => {
  const requests = [];
  const h = (tag, attrs, ...children) => ({
    tag, attrs: attrs || {}, children: children.flat(Infinity).filter((child) => child !== null && child !== undefined),
    replaceChildren(...items) { this.children = items; },
  });
  const ctx = vm.createContext({ ...require('./language.cjs'), h, fmtDate: () => 'Dec 31, 2026', async api(method, path) { requests.push([method, path]); }, async reload() {}, fail(error) { throw error; } });
  const source = fs.readFileSync('web/app.js', 'utf8');
  vm.runInContext(source.slice(source.indexOf('function mailDecisions('), source.indexOf('function vendorForm(')), ctx);
  const nodes = (node) => typeof node === 'object' ? [node, ...node.children.flatMap(nodes)] : [];
  const text = (node) => typeof node === 'object' ? node.children.map(text).join('') : String(node);
  const vendor = { id: 'v1', mail_decisions: [
    { id: 'a', document: 'AB_1.pdf', heading: 'auftragsbestätigung', file: '', created_at: '' },
    { id: 'b', document: 'M-1.pdf', heading: '', file: 'mitteilung', created_at: '' },
  ] };
  const box = ctx.mailDecisions(vendor);
  assert.match(text(box), /AB_1.pdf.*Heading “auftragsbestätigung” · Dec 31.*M-1.pdf.*File name “mitteilung”/);
  for (const id of ['a', 'b']) {
    await nodes(box).find((node) => node.tag === 'button').attrs.onclick();
    assert.deepEqual(requests.at(-1), ['DELETE', `/api/vendors/v1/mail-decisions/${id}`]);
  }
  assert.equal(text(box), '');
  assert.equal(text(ctx.mailDecisions({ id: 'v2' })), '');
});

test('the remembered places of a vendor are listed and can be removed', async () => {
  const requests = [];
  const h = (tag, attrs, ...children) => {
    const node = { tag, attrs, children: children.flat(Infinity).filter((child) => child !== null), replaceChildren(...list) { node.children = list; } };
    return node;
  };
  const ctx = vm.createContext({ ...require('./language.cjs'), h, fmtDate: () => 'Dec 31', can: () => true, api: async (...request) => requests.push(request), fail: (error) => { throw error; } });
  const source = fs.readFileSync('web/app.js', 'utf8');
  vm.runInContext(source.slice(source.indexOf('const PLACED_FIELDS'), source.indexOf('const RHYTHMS =')), ctx);
  const nodes = (node) => typeof node === 'object' ? [node, ...node.children.flatMap(nodes)] : [];
  const text = (node) => typeof node === 'object' ? node.children.map(text).join(' ') : String(node);
  const box = ctx.vendorLayouts({ id: 'v1', layouts: [{ id: 'l1', document: 'a.pdf', created_at: '', rules: [
    { field: 'invoice_id', anchor: 'belegkennung', place: { below: 2 } }, { field: 'amount', anchor: 'gesamt', place: 'behind' }] }] });
  assert.match(text(box), /Learned from a\.pdf.*Invoice ID 2 lines below “belegkennung”.*Invoice total Behind “gesamt”/);
  for (const field of ['invoice_id', 'amount']) {
    await nodes(box).find((node) => node.tag === 'button').attrs.onclick();
    assert.deepEqual(requests.at(-1), ['DELETE', `/api/vendors/v1/layouts/l1/${field}`]);
  }
  assert.equal(text(box), '');
  assert.equal(text(ctx.vendorLayouts({ id: 'v2' })), '');
});

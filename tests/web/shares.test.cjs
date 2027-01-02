const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

const walk = (node) => Array.isArray(node) ? node.flatMap(walk) : node && typeof node === 'object' ? [node, ...node.children.flatMap(walk)] : [];
const copy = (value) => JSON.parse(JSON.stringify(value));
const tags = ['a', 'b', 'c'].map((id) => ({ id, name: `House ${id}`, group_id: 'g' }));

function harness(answer, shares = []) {
  const calls = [], modals = [];
  const h = (tag, attrs = {}, ...children) => ({
    tag, ...(attrs || {}), value: attrs?.value ?? '', checked: !!attrs?.checked, children: children.flat(Infinity), focus() {},
    replaceChildren(...nodes) { this.children = nodes.flat(Infinity); },
  });
  const context = vm.createContext({ ...require('./language.cjs'), ...require('./roles.cjs'), h, locale: 'en', Intl,
    S: { tags: { groups: [{ id: 'g', name: 'House' }], tags, shares } },
    tagById: (id) => tags.find((tag) => tag.id === id),
    setTimeout: (run) => { run(); }, clearTimeout() {},
    inp: (value, attrs) => h('input', { value, ...attrs }), sel: (value, options, attrs) => h('select', { value, options, ...attrs }),
    field: (label, input) => h('div', {}, label, input),
    checkbox: (label, checked) => { const box = h('label', {}, label); box.input = h('input', { checked }); return box; },
    money: (d) => `${d.amount.toFixed(2)} ${d.currency}`, modal: (title, body, actions) => modals.push({ tree: h('div', {}, body), actions }),
    reload: async () => {}, render() {},
    api: async (method, path, body) => { calls.push({ method, path, body: copy(body) }); return answer(method, path, body); },
  });
  const source = fs.readFileSync('web/app.js', 'utf8');
  vm.runInContext(source.slice(source.indexOf('const percentText ='), source.indexOf('function tagNames(')), context);
  vm.runInContext(source.slice(source.indexOf('/** What each tag gets of a divided'), source.indexOf('// Change the tags of many invoices')), context);
  return { context, calls, modals };
}

test('typed numbers, equal parts and the sum are exact', () => {
  const { context } = harness(() => null);
  for (const [typed, exact] of [['33,33', '33.33'], ['1.234,56', '1234.56'], ['1,234.56', '1234.56'], [' 50 % ', '50'], ['7', '7']]) {
    assert.equal(context.typedDecimal(typed), exact);
  }
  for (const count of [2, 3, 7, 11]) {
    const sum = context.equalShares(count).reduce((sum, share) => sum + Math.round(share * 100), 0);
    assert.equal(sum, 10000);
  }
  const sum = (...shares) => context.shareSum(shares.map((share) => ({ share })), 100, (value) => `${value} %`);
  assert.equal(sum('33.33', '33.33', '33.34'), 'Sum: 100 %');
  assert.equal(sum('60', '30.5'), 'Sum: 90.5 %, 9.5 % missing');
  assert.equal(sum('60', '60'), 'Sum: 120 %, 20 % too much');
});

test('an invoice is divided in equal parts, and the shares are saved', async () => {
  const { context, calls, modals } = harness((method, path, body) => path === '/api/saved-shares' ? { id: 's1' }
    : { parts: (body.parts || []).map((part) => ({ tag_id: part.tag, percent: part.share, total: '1.00' })), currency: 'EUR' });
  context.divideDialog({ id: 'd', amount: 3, currency: 'EUR' }, { id: 'g', name: 'House' });
  const { tree, actions } = modals[0];
  const press = (label) => walk(tree).find((node) => node.tag === 'button' && node.children.includes(label)).onclick({ preventDefault() {} });
  press('Equal parts');
  await new Promise(setImmediate);
  assert.deepEqual(calls.at(-1).body.parts.map((part) => part.share), ['33.33', '33.34', '33.33']);
  assert.equal(calls.at(-1).body.dry_run, true);
  const keep = walk(tree).find((node) => node.input);
  keep.input.checked = true;
  walk(tree).find((node) => node['aria-label'] === 'Name of the saved shares').value = 'Insurance';
  calls.length = 0;
  await actions[0].onclick();
  assert.deepEqual(calls.map((call) => call.path), ['/api/documents/d/shares', '/api/saved-shares', '/api/documents/d/shares']);
  assert.equal(calls[1].body.name, 'Insurance');
  assert.deepEqual(calls[2].body, { saved: 's1' });
});

test('saved shares are used as they are until someone types', async () => {
  const saved = [{ id: 's1', name: 'Insurance', group: 'g', parts: [{ tag: 'a', share: '60' }, { tag: 'b', share: '40' }] }];
  const { context, calls, modals } = harness(() => ({ parts: [] }), saved);
  context.divideDialog({ id: 'd', amount: null }, { id: 'g', name: 'House' });
  const { tree, actions } = modals[0];
  const select = walk(tree).find((node) => node.tag === 'select');
  select.value = 's1';
  select.onchange();
  await actions[0].onclick();
  assert.deepEqual(calls.at(-1).body, { saved: 's1' });
  const share = walk(tree).find((node) => node['aria-label'] === 'Share of House a');
  assert.equal(share.value, '60');
  share.value = '70';
  share.oninput();
  await actions[0].onclick();
  assert.deepEqual(calls.at(-1).body, { basis: 'percent', parts: [{ tag: 'a', share: '70' }, { tag: 'b', share: '40' }] });
});

const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

const official = { id: 'official', name: 'Official', source_type: 'git', location: 'https://github.com/invoiceradar/plugins.git' };
const custom = { id: 'custom/id', name: 'Custom', source_type: 'git', location: 'https://example.com/plugins.git' };

function harness() {
  const dialogs = [], calls = [], errors = [];
  let sources = [official, custom];
  const h = (tag, attrs = {}, ...children) => ({ tag, attrs, value: attrs.value ?? '', children: children.flat(Infinity) });
  const context = vm.createContext({ ...require('./language.cjs'),
    S: { pluginSources: [official], ui: { pluginTab: custom.id } }, pluginCatalogs: new Map([[custom.id, {}]]),
    h, inp: (value) => h('input', { value }), sel: (value, options) => h('select', { value, options }),
    field: (label, input) => h('label', {}, label, input), rowItem: (name, location, control) => h('div', {}, name, location, control),
    modal: (title, body, actions) => { const dialog = { title, body, actions }; dialogs.push(dialog); return () => {}; },
    reload: async () => { context.S.pluginSources = sources; }, renderInPlace: () => {},
    api: async (method, path, body) => {
      calls.push({ method, path, body: body && JSON.parse(JSON.stringify(body)) });
      if (method === 'PATCH') sources = [official, { ...custom, ...body }];
      if (method === 'DELETE') sources = [official];
      if (method === 'POST') {
        const source = { id: 'new-source', ...body };
        sources = [...sources, source];
        return source;
      }
    },
    fail: (error) => { errors.push(error); }, toast: () => {},
  });
  const source = fs.readFileSync('web/app.js', 'utf8');
  vm.runInContext(source.slice(source.search(/(?:async )?function managePluginSources\(/), source.indexOf('function editPlugin(')), context);
  return { context, dialogs, calls, errors };
}

function elements(tree) {
  return (Array.isArray(tree) ? tree : [tree]).flatMap((node) => node && typeof node === 'object' ? [node, ...elements(node.children || [])] : []);
}

test('opening source management fetches custom sources added since the page loaded', async () => {
  const app = harness();
  await app.context.managePluginSources();
  const nodes = elements(app.dialogs[0].body);
  assert.ok(nodes.some((el) => el.children.includes(custom.location)));
  assert.equal(nodes.filter((el) => el.tag === 'button' && el.children.includes('Remove')).length, 1);
});

test('editing a custom source sends its stable ID and invalidates the catalog', async () => {
  const app = harness();
  await app.context.managePluginSources();
  const edit = elements(app.dialogs[0].body).find((el) => el.tag === 'button' && el.children.includes('Edit'));
  assert.ok(edit, 'custom sources need an Edit action');
  await edit.attrs.onclick();
  const dialog = app.dialogs.at(-1);
  const inputs = elements(dialog.body).filter((el) => el.tag === 'input');
  assert.equal(inputs[0].value, 'Custom');
  assert.equal(inputs[1].value, custom.location);
  inputs[1].value = 'https://example.com/updated.git';
  await dialog.actions.find((action) => action.label === 'Save source').onclick();
  assert.deepEqual(app.calls, [{ method: 'PATCH', path: '/api/plugin-sources/custom%2Fid', body: { name: 'Custom', source_type: 'git', location: 'https://example.com/updated.git' } }]);
  assert.equal(app.context.pluginCatalogs.has(custom.id), false);
  assert.deepEqual(app.errors, []);
});

test('removing a custom source clears its selected catalog', async () => {
  const app = harness();
  await app.context.managePluginSources();
  const remove = elements(app.dialogs[0].body).find((el) => el.tag === 'button' && el.children.includes('Remove'));
  assert.ok(remove);
  await remove.attrs.onclick();
  assert.equal(app.calls[0].path, '/api/plugin-sources/custom%2Fid');
  assert.equal(app.calls[0].method, 'DELETE');
  assert.equal(app.context.S.ui.pluginTab, 'all');
  assert.equal(app.context.pluginCatalogs.has(custom.id), false);
});

test('HTTP directory sources can be added and selected when editing', async () => {
  const app = harness();
  await app.context.managePluginSources();
  const dialog = app.dialogs[0];
  const nodes = elements(dialog.body);
  const type = nodes.find((el) => el.tag === 'select');
  assert.ok(type.attrs.options.some(([value]) => value === 'http'));
  type.value = 'http';
  const inputs = nodes.filter((el) => el.tag === 'input');
  inputs[0].value = 'HTTP directory';
  inputs[1].value = 'https://example.com/plugins/';
  await dialog.actions.find((action) => action.label === 'Add source').onclick();
  assert.deepEqual(app.calls[0], { method: 'POST', path: '/api/plugin-sources', body: { name: 'HTTP directory', source_type: 'http', location: 'https://example.com/plugins/' } });
  await app.context.managePluginSources();
  const edits = elements(app.dialogs.at(-1).body).filter((el) => el.tag === 'button' && el.children.includes('Edit'));
  await edits.at(-1).attrs.onclick();
  assert.equal(elements(app.dialogs.at(-1).body).find((el) => el.tag === 'select').value, 'http');
});

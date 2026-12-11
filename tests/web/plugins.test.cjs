const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

const sources = [{ id: 'official', name: 'Official' }, { id: 'custom/id', name: 'Custom' }];
const catalogs = {
  official: { plugins: [{ file: 'shared.json', location: '/official/shared.json' }, { file: 'new.json', location: '/official/new.json' }] },
  'custom/id': { plugins: [{ file: 'shared.json', location: '/custom/shared.json' }, { file: 'blocked.json', location: '/custom/blocked.json', incompatibility: 'Unsupported capability' }] },
};
function harness(tab = 'all', responses = catalogs) {
  const calls = [], errors = [];
  const h = (tag, attrs = {}, ...children) => ({
    tag, attrs, value: attrs.value ?? '', children: children.flat(Infinity), isConnected: true,
    append(...nodes) { this.children.push(...nodes.flat(Infinity)); },
    replaceChildren(...nodes) { this.children = nodes.flat(Infinity); },
    addEventListener(type, handler) { this[type] = handler; },
  });
  const context = vm.createContext({
    S: { ui: { pluginTab: tab }, pluginSources: sources, plugins: [{ id: 'installed', name: 'Installed plugin', version: '1', source_category: 'official', source_file: 'shared.json', file_path: '/official/shared.json' }] },
    h, inp: (value, attrs) => h('input', { value, ...attrs }), sel: () => h('select'),
    field: (name, input) => h('label', {}, name, input), rowItem: (...children) => h('div', {}, ...children),
    avatar: () => null, newEmailIntegration() {}, managePluginSources() {}, render() {}, reload: async () => {}, toast() {},
    fail: (error) => errors.push(error),
    api: async (method, path, body) => {
      calls.push({ method, path, body: body && JSON.parse(JSON.stringify(body)) });
      if (method === 'GET') {
        const response = responses[new URL(path, 'http://localhost').searchParams.get('source')];
        if (response instanceof Error) throw response;
        return response;
      }
    },
  });
  const source = fs.readFileSync('web/app.js', 'utf8');
  vm.runInContext(source.slice(source.indexOf('const pluginCatalogs ='), source.indexOf('async function previewPlugin(')), context);
  const tree = context.pluginsSettings();
  return { context, tree, calls, errors, settle: () => new Promise(setImmediate) };
}
function nodes(tree) {
  return tree && typeof tree === 'object' ? [tree, ...tree.children.flatMap(nodes)] : [];
}
const text = (tree) => nodes(tree).flatMap((node) => node.children.filter((child) => typeof child === 'string')).join(' ');
async function click(node) { await node.attrs.onclick({ currentTarget: node }); }

test('All lists installed plugins and available plugins from every source', async () => {
  const app = harness();
  await app.settle();
  assert.match(text(app.tree), /Installed plugin/);
  assert.match(text(app.tree), /new.json/);
  assert.match(text(app.tree), /\/custom\/shared.json/);
  assert.equal(nodes(app.tree).filter((node) => node.tag === 'button' && node.children.includes('Install')).length, 2);
  const customRow = nodes(app.tree).find((node) => node.children.includes('shared.json'));
  await click(nodes(customRow).find((node) => node.tag === 'button'));
  assert.deepEqual(app.calls.at(-1), { method: 'POST', path: '/api/plugins/install', body: { source: 'custom/id', file: 'shared.json' } });
});

test('All keeps successful catalogs visible when another source fails', async () => {
  const app = harness('all', { ...catalogs, official: new Error('Source unavailable') });
  await app.settle();
  assert.match(text(app.tree), /Source unavailable/);
  assert.match(text(app.tree), /\/custom\/shared.json/);
  assert.match(text(app.tree), /Unsupported capability/);
  const blockedRow = nodes(app.tree).find((node) => node.children.includes('blocked.json'));
  assert.equal(nodes(blockedRow).some((node) => node.tag === 'button'), false);
});

test('source selection loads only its catalog and excludes its installed files', async () => {
  const app = harness('official');
  await app.settle();
  assert.match(text(app.tree), /new.json/);
  assert.doesNotMatch(text(app.tree), /\/custom\//);
  assert.equal(app.calls.length, 1);
  assert.equal(nodes(app.tree).filter((node) => node.children.includes('shared.json')).length, 0);
});

test('All searches available catalogs and refreshes all sources', async () => {
  const app = harness();
  await app.settle();
  const search = nodes(app.tree).find((node) => node.tag === 'input');
  search.value = '/custom/';
  search.input();
  assert.match(text(app.tree), /shared.json/);
  assert.doesNotMatch(text(app.tree), /new.json/);
  await click(nodes(app.tree).find((node) => node.children.includes('Refresh catalog')));
  await app.settle();
  assert.equal(app.calls.filter((call) => call.method === 'GET').length, 4);
  assert.deepEqual(app.errors, []);
});

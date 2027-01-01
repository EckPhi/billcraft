const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const forms = require('./forms.cjs');

const MASK = '********';

// Real DOM elements are not needed: only values and events matter here.
function form(schema, config) {
  const inputs = [];
  const h = (tag, attrs = {}) => {
    const listeners = {};
    const element = { tag, ...attrs, addEventListener: (name, fn) => { listeners[name] = fn; }, fire: (name) => listeners[name]?.() };
    return element;
  };
  const wrap = (el) => {
    const outer = h('div');
    inputs.push({ el, change: (values) => { Object.assign(el, values); outer.fire('change'); } });
    return outer;
  };
  const context = vm.createContext({ ...require('./language.cjs'),
    S: { plugins: [{ id: 'shop', definition: { configSchema: schema } }] },
    h, inp: (value) => h('input', { value }), icon: () => null,
    sel: (value) => h('select', { value }),
    field: (_label, el) => (el.tag === 'input' || el.tag === 'select' ? wrap(el) : h('div')),
    checkbox: (_label, checked) => { const el = h('input', { checked }); const outer = wrap(el); outer.input = el; return outer; },
  });
  const source = fs.readFileSync('web/app.js', 'utf8');
  vm.runInContext(source.slice(source.indexOf('function integrationForm('), source.indexOf('async function loadChoices(')), context);
  forms(context);
  const [, collect] = context.integrationForm({ kind: 'plugin', plugin_id: 'shop', config });
  const settings = inputs.filter(({ el }) => el.value !== undefined || el.checked !== undefined);
  return { settings, config: () => JSON.parse(JSON.stringify(collect().config)) };
}

for (const [type, edit, expected] of [
  ['number', { value: '7' }, 7],
  ['boolean', { checked: true }, true],
  ['string', { value: 'north' }, 'north'],
]) {
  test(`a hidden value survives when its setting is now a ${type}`, () => {
    const view = form({ pin: { type } }, { pin: MASK });
    assert.deepEqual(view.config(), { pin: MASK });
    const setting = view.settings.find(({ el }) => ('checked' in edit ? 'checked' in el : el.type !== undefined && el.type !== 'password'));
    assert.notEqual(setting.el.value, MASK);
    setting.change(edit);
    assert.deepEqual(view.config(), { pin: expected });
  });
}

test('other settings are sent as before', () => {
  const view = form({ pin: { type: 'password' }, days: { type: 'number' } }, { pin: MASK, days: 30 });
  assert.deepEqual(view.config(), { pin: MASK, days: 30 });
});

test('hidden destination settings are kept until someone changes them', async () => {
  const h = (tag, attrs, ...children) => {
    const listeners = {};
    return { tag, ...attrs, append() {}, addEventListener: (name, fn) => { listeners[name] = fn; }, fire: (name) => listeners[name]?.() };
  };
  const inputs = {}, sent = [];
  let save;
  const context = vm.createContext({ ...require('./language.cjs'),
    S: {}, TYPE_LABELS: {}, h, inp: (value) => h('input', { value }), exporterAccess: () => null,
    exporterDefinitions: () => new Map([['target', { fields: ['number', 'bool', 'text', 'other'].map((type) => ({ key: type, label: type, type })).concat(['missing', 'empty'].map((key) => ({ key, label: key, type: 'bool', required: true }))) }]]),
    field: (label, el) => { inputs[label] = el; return el; },
    checkbox: (label, checked) => { inputs[label] = h('input', { checked }); return { input: inputs[label] }; },
    modal: (_title, _body, actions) => { save = actions.find((action) => action.label === 'Save').onclick; },
    api: async (_method, _url, body) => sent.push(JSON.parse(JSON.stringify(body.fields))),
    toast() {}, reload: async () => {}, render() {},
  });
  const source = fs.readFileSync('web/app.js', 'utf8');
  vm.runInContext(source.slice(source.indexOf('function editDestination('), source.indexOf('// ---------- integrations ----------')), context);
  forms(context);
  context.editDestination({ id: '1', exporter_id: 'target', name: 'Target', fields: { number: MASK, bool: MASK, text: MASK, other: 'same', empty: null } });
  await save();
  assert.deepEqual(sent.pop(), { missing: false, empty: false });
  inputs.number.value = '3';
  inputs.bool.checked = true;
  inputs.bool.fire('change');
  inputs.text.value = 'new';
  await save();
  assert.deepEqual(sent.pop(), { number: 3, bool: true, text: 'new', missing: false, empty: false });
});

test('booking settings are sent only after a change', async () => {
  const controls = {}, sent = [];
  const element = (attrs) => ({ ...attrs, append() {}, addEventListener() {}, dispatchEvent() {}, options: [{}] });
  let save;
  const context = vm.createContext({ ...require('./language.cjs'),
    S: { tags: { groups: [{ id: 'g', name: 'Group' }], tags: [{ id: 'a', name: 'A' }, { id: 'b', name: 'B' }] } }, TYPE_LABELS: {}, Event: class {},
    h: (_tag, attrs) => element(attrs), inp: (value) => element({ value }), sel: (value) => element({ value }), exporterAccess: () => null, patternEditor: () => null,
    exporterDefinitions: () => new Map([['folder', { fields: [{ key: 'pattern', type: 'folder_pattern' }] }]]),
    field: (_label, el) => el, checkbox: (label, checked) => { controls[label] = element({ checked }); return { input: controls[label] }; },
    modal: (_title, _body, actions) => { save = actions.find((action) => action.label === 'Save').onclick; },
    api: async (_method, _url, body) => sent.push(JSON.parse(JSON.stringify(body))), toast() {}, reload: async () => {}, render() {},
  });
  const source = fs.readFileSync('web/app.js', 'utf8');
  vm.runInContext(source.slice(source.indexOf('function editDestination('), source.indexOf('// ---------- integrations ----------')), context);
  // The saved order of the tags differs from the order in the form.
  forms(context);
  context.editDestination({ id: '1', exporter_id: 'folder', name: 'Folder', fields: {}, booking: { group: 'g', excluded_tags: ['b', 'a'] } });
  await save();
  assert.equal(sent.at(-1).booking, undefined);
  assert.deepEqual(sent.at(-1).fields, {});
  controls.B.checked = false;
  await save();
  assert.deepEqual(sent.at(-1).booking, { group: 'g', excluded_tags: ['a'], schedule: null });
});

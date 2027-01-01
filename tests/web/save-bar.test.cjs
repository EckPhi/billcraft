const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

const source = fs.readFileSync('web/app.js', 'utf8');

function harness() {
  const h = (tag, attrs = {}, ...children) => {
    const listeners = {};
    return { tag, ...attrs, children, append(...nodes) { this.children.push(...nodes); },
      addEventListener(type, handler) { listeners[type] = handler; }, fire: (type) => listeners[type]() };
  };
  const context = vm.createContext({ ...require('./language.cjs'), h, currentOrg: 'org' });
  vm.runInContext(source.slice(source.indexOf('function changesOf('), source.indexOf('// A secret stays visible')), context);
  const content = h('main');
  const form = { name: 'a', secret: '' }, saved = [];
  let answer = async () => 'Connected.';
  const bar = context.saveBar(content, {
    changed: context.tracked(() => form), connection: () => form.secret || null,
    test: () => answer(), save: async () => { saved.push({ ...form }); if (form.name === 'bad') throw new Error('Refused'); },
  });
  const [note, saveButton] = bar.children, [testNote, testButton] = bar.testRow.children;
  return { context, content, form, saved, bar, note, testNote, testButton, saveButton, answers: (next) => { answer = next; },
    enter(values) { Object.assign(form, values); content.fire('input'); } };
}

test('saving is only possible while something is not saved', async () => {
  const app = harness();
  assert.deepEqual([app.saveButton.disabled, app.bar.className, app.note.textContent], [true, 'save-bar', '']);
  app.enter({ name: 'b' });
  assert.deepEqual([app.saveButton.disabled, app.bar.className, app.note.textContent], [false, 'save-bar unsaved', 'Unsaved changes']);
  assert.match(app.saveButton.className, /primary/);
  app.enter({ name: 'a' });
  assert.equal(app.saveButton.disabled, true);
  app.enter({ name: 'bad' });
  await app.saveButton.onclick();
  assert.equal(app.note.textContent, 'Refused');
  assert.deepEqual([app.saveButton.disabled, app.content.inert], [false, false]);
});

test('a new secret that is not tested is saved with a plain button', async () => {
  const app = harness();
  app.enter({ secret: 'one' });
  assert.deepEqual([app.saveButton.disabled, app.saveButton.textContent, app.saveButton.className, app.note.textContent], [false, 'Save untested', 'btn', 'Not tested yet']);
  await app.testButton.onclick();
  assert.deepEqual([app.saveButton.disabled, app.saveButton.textContent, app.testNote.textContent, app.note.textContent], [false, 'Save', 'Connected.', 'Unsaved changes']);
  app.enter({ secret: 'two' });
  assert.equal(app.saveButton.textContent, 'Save untested');
  // What is entered during a test was not tested.
  app.answers(async () => { app.enter({ secret: 'three' }); return 'Connected.'; });
  await app.testButton.onclick();
  assert.equal(app.saveButton.textContent, 'Save untested');
});

test('after a failed test, saving stays possible', async () => {
  const app = harness();
  app.answers(async () => { throw new Error('Offline'); });
  app.enter({ secret: 'one' });
  await app.testButton.onclick();
  assert.deepEqual([app.saveButton.disabled, app.saveButton.textContent, app.testNote.textContent], [false, 'Save untested', 'Offline']);
  assert.match(app.testNote.className, /problem/);
  await app.saveButton.onclick();
  assert.equal(app.saved.length, 1);
});

test('only changed settings are sent', () => {
  const { context } = harness();
  const before = { on: false, list: [1], smtp: { host: 'a', port: 1 } };
  assert.deepEqual(JSON.parse(JSON.stringify(context.changesOf(before, { on: false, list: [1, 2], smtp: { host: 'a', port: 2 } }))), { list: [1, 2], smtp: { port: 2 } });
  assert.equal(context.isEmpty(context.changesOf(before, structuredClone(before))), true);
});

test('drawing a form again replaces the listeners of the earlier one', () => {
  const app = harness();
  let earlier = 0, latest = 0;
  app.context.saveBar(app.content, { changed: () => { earlier += 1; return false; }, save: async () => {} });
  app.context.saveBar(app.content, { changed: () => { latest += 1; return false; }, save: async () => {} });
  [earlier, latest] = [0, 0];
  app.content.fire('input');
  assert.deepEqual([earlier, latest], [0, 1]);
});

test('a result is only for the values that were tested', async () => {
  const { context } = harness();
  let address = 'one';
  const gate = context.testGate(() => null, async () => 'Connected.', {}, () => address);
  await gate.test();
  assert.equal(gate.note(), 'Connected.');
  address = 'two';
  assert.equal(gate.note(), '');
});

test('a result without changes stays when the page is drawn again, but never an entered secret', async () => {
  const { context } = harness();
  const kept = {};
  let secret = null;
  const gate = () => context.testGate(() => secret, async () => 'Connected.', kept);
  await gate().test();
  assert.equal(gate().note(), 'Connected.');
  secret = 'marker';
  await gate().test();
  assert.equal(kept.result, null);
  assert.equal(context.keptTest('mail', { host: 'a' }), context.keptTest('mail', { host: 'a' }));
  assert.notEqual(context.keptTest('mail', { host: 'a' }), context.keptTest('mail', { host: 'b' }), 'saved again elsewhere');
});

test('a failed test of the saved settings is reported too', async () => {
  const { context, content } = harness();
  const states = [];
  const bar = context.saveBar(content, { changed: () => false, save: async () => {}, test: async () => { throw new Error('Rejected'); }, onState: (state) => states.push(state) });
  await bar.testRow.children[1].onclick();
  assert.deepEqual([states[0], states.at(-1)], ['ready', 'failed']);
});

const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

function harness() {
  const dialogs = [], calls = [];
  let openPrompt = null;
  const context = vm.createContext({ ...require('./language.cjs'),
    S: { integrations: [], plugins: [], ui: {} },
    $: (selector) => (selector === '.modal-back[data-prompt]' ? openPrompt : null),
    document: { querySelectorAll: () => [{ dataset: {}, isConnected: true }], body: {} },
    MutationObserver: class { observe() {} },
    modal: (title, body, actions) => { dialogs.push({ title, body, actions }); return () => {}; },
    api: async (method, url, body) => { calls.push({ url, body }); },
    h: (...args) => args, field: (...args) => args, sel: (value, options) => ({ value, options }),
    toast: () => {}, fail: () => {}, reload: async () => {}, render: () => {},
  });
  const source = fs.readFileSync('web/app.js', 'utf8');
  vm.runInContext(source.slice(source.indexOf('// Select options for loaded choices'), source.indexOf('function integrationDialog(')), context);
  return { context, dialogs, calls, setOpen: (v) => { openPrompt = v; } };
}

const plain = (v) => JSON.parse(JSON.stringify(v));
const found = [{ value: 't1', label: 'Main' }, { value: 't2', label: 't2' }];

test('loaded choices keep a saved value that the site no longer lists', () => {
  const { context } = harness();
  assert.deepEqual(plain(context.configChoices('', found)), [['', 'Choose…'], ['t1', 'Main (t1)'], ['t2', 't2']]);
  assert.deepEqual(plain(context.configChoices('t2', found).map(([v]) => v)), ['t1', 't2']);
  assert.deepEqual(plain(context.configChoices('old', found)[0]), ['old', 'old (current, not found on the site)']);
  assert.deepEqual(plain(context.configChoices(7, found)[0]), ['7', '7 (current, not found on the site)']);
});

test('a question arriving while another dialog is open is shown later', () => {
  const { context, dialogs, setOpen } = harness();
  const item = { integration_id: 'i1', name: 'Portal', prompt: { id: 'p2', title: 'Team', options: found } };
  setOpen({});
  context.choiceDialog(item);
  assert.equal(dialogs.length, 0);
  setOpen(null);
  context.choiceDialog(item);
  assert.equal(dialogs.length, 1);
  assert.equal(dialogs[0].title, 'Choose Team');
  // Polling again does not open the same question twice.
  context.choiceDialog(item);
  assert.equal(dialogs.length, 1);
});

test('saving sends the chosen value for the waiting question', async () => {
  const { context, dialogs, calls } = harness();
  context.choiceDialog({ integration_id: 'i1', name: 'Portal', prompt: { id: 'p1', title: 'Team', options: found } });
  const save = dialogs[0].actions.find((a) => a.label === 'Save');
  await assert.rejects(save.onclick(), /Choose a value/);
  const pick = dialogs[0].body[1][1];
  pick.value = 't2';
  await save.onclick();
  assert.deepEqual(plain(calls), [{ url: '/api/integrations/i1/choose', body: { prompt: 'p1', value: 't2' } }]);
});

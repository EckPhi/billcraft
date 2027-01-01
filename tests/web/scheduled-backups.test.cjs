const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const forms = require('./forms.cjs');

const source = fs.readFileSync('web/app.js', 'utf8');
const walk = (node) => Array.isArray(node) ? node.flatMap(walk) : node && typeof node === 'object' ? [node, ...node.children.flatMap(walk)] : [];
const text = (tree) => walk(tree).flatMap((node) => node.children.filter((child) => typeof child === 'string')).join(' ');
const labelled = (tree, label) => walk(tree).find((node) => node.attrs['aria-label'] === label);
const button = (tree, label) => walk(tree).find((node) => node.tag === 'button' && node.children.includes(label));

function harness(answer) {
  const calls = [], timers = [];
  const h = (tag, attrs = {}, ...children) => ({ tag, attrs: attrs || {}, value: attrs?.value ?? '', children: children.flat(Infinity), isConnected: true,
    listeners: {}, addEventListener(type, handler) { this.listeners[type] = handler; }, replaceChildren(...nodes) { this.children = nodes.flat(Infinity); } });
  const context = vm.createContext({ ...require('./language.cjs'),
    h, currentOrg: 'org', S: { orgs: [{ id: 'org', timezone: 'Europe/Vienna' }] }, Intl,
    checkbox: (label, checked, hint) => Object.assign(h('label', {}, label, hint), { input: { checked } }),
    inp: (value, attrs) => h('input', { value, ...attrs }), sel: (value, options, attrs) => h('select', { value, ...attrs }),
    rowItem: (title, hint, control) => h('div', {}, title, hint, control),
    fmtTime: (value) => value, toast() {}, fail(error) { throw error; },
    setTimeout: (work) => timers.push(work), clearTimeout() {},
    api: async (method, path, body) => { calls.push([method, path, body && JSON.parse(JSON.stringify(body))]); return answer(method, path); },
  });
  vm.runInContext(source.slice(source.indexOf('const WEEKDAYS ='), source.indexOf('function generalSettings()')), context);
  forms(context);
  const content = h('main');
  content.headActions = h('div');
  const show = (data, redraw = async () => {}) => context.backupSchedule(data, redraw, content);
  return { context, calls, timers, show, save: () => button(content.headActions, 'Save') };
}

const data = (extra = {}, settings = {}) => ({ inside_data: false, running: false, next: null, last: null, failed: null, ...extra,
  settings: { every: 'off', weekday: 6, hour: 2, timezone: '', folder: '', keep: 7, credentials: false, since: null, paused: false, ...settings } });

test('saving sends only what a person can choose', async () => {
  const { calls, show, save } = harness(() => null);
  const form = show(data());
  labelled(form, 'Schedule').value = 'weekly';
  labelled(form, 'Schedule').listeners.change();
  labelled(form, 'Folder').value = ' /backups ';
  await save().attrs.onclick();
  assert.deepEqual(calls, [['PUT', '/api/backup/schedule', { every: 'weekly', weekday: 6, hour: 2, timezone: 'Europe/Vienna', folder: '/backups', keep: 7, credentials: false }]]);
});

test('a saved time zone of the server is not replaced', () => {
  const { show } = harness(() => null);
  assert.equal(labelled(show(data({}, { folder: '/backups' })), 'Time zone').value, '');
});

test('the page shows the last backup and every problem', () => {
  const { show } = harness(() => null);
  const page = text(show(data({ last: { at: 'yesterday', size: 12_345_678, name: 'a.zip' }, next: 'tomorrow', inside_data: true,
    failed: { at: 'today', error: 'The disk is gone' } }, { every: 'daily', folder: '/data/x' })));
  for (const part of [/Last backup:/, /yesterday/, /12[.,]3 MB/, /Next backup: tomorrow/, /from today failed\. The disk is gone/, /inside the BillCraft data folder/]) assert.match(page, part);
  assert.match(text(show(data({}, { every: 'daily', folder: '/b', paused: true }))), /paused, because this installation was restored/);
  assert.match(text(show(data())), /There is no backup yet/);
});

test('a backup by hand is followed until it ends, and the form stays', async () => {
  const saved = { every: 'off', folder: '/backups' };
  const answers = [data({ running: true }, saved), data({ last: { at: 'now', size: 10, name: 'a.zip' } }, saved)];
  const { calls, timers, show } = harness(() => answers.shift());
  const form = show(data({}, saved));
  labelled(form, 'Hour').value = '5';
  const start = button(form, 'Back up now');
  assert.equal(start.disabled, false);
  await start.attrs.onclick();
  assert.equal(start.disabled, true);
  assert.match(text(form), /A backup is running/);
  await timers.pop()();
  assert.match(text(form), /10 bytes/);
  assert.equal(start.disabled, false);
  assert.equal(timers.length, 0);
  assert.equal(labelled(form, 'Hour').value, '5');
  assert.deepEqual(calls.map(([method, path]) => `${method} ${path}`), ['POST /api/backup/schedule/run', 'GET /api/backup/schedule']);
});

test('a backup by hand needs a saved folder', () => {
  const { show } = harness(() => null);
  assert.equal(button(show(data()), 'Back up now').disabled, true);
});

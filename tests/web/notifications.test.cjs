const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const forms = require('./forms.cjs');

const source = fs.readFileSync('web/app.js', 'utf8');
const walk = (node) => Array.isArray(node) ? node.flatMap(walk) : node && typeof node === 'object' ? [node, ...node.children.flatMap(walk)] : [];
const text = (tree) => walk(tree).flatMap((node) => node.children.filter((child) => typeof child === 'string')).join(' ');

function harness() {
  const calls = [];
  const h = (tag, attrs = {}, ...children) => ({ tag, attrs: attrs || {}, value: attrs?.value ?? '', children: children.flat(Infinity), addEventListener() {} });
  const checkbox = (label, checked, hint) => Object.assign(h('label', {}, label, hint), { input: { checked } });
  const context = vm.createContext({ ...require('./language.cjs'),
    h, currentOrg: 'org', checkbox, inp: (value, attrs) => h('input', { value, ...attrs }), sel: (value, options, attrs) => h('select', { value, ...attrs }),
    field: (label, input) => h('div', {}, label, input), rowItem: (title, hint, control) => h('div', {}, title, hint, control),
    fmtDate: (value) => value, fmtTime: (value) => value, toast() {}, fail(error) { throw error; },
    api: async (method, path, body) => {
      calls.push([method, path, body && JSON.parse(JSON.stringify(body))]);
    },
    mailServerNotice: () => h('p', {}, 'mail server warning'),
  });
  vm.runInContext(source.slice(source.indexOf('const NOTIFICATION_STATUS ='), source.indexOf('function backupSettings()')), context);
  forms(context);
  const render = context.notificationForm;
  context.notificationForm = (data, redraw) => {
    const body = h('main');
    body.headActions = { replaceChildren(...nodes) { this.children = nodes; } };
    return [...render(data, redraw, body), ...body.headActions.children];
  };
  const button = (tree, label) => walk(tree).find((node) => node.tag === 'button' && node.children.includes(label));
  const labelled = (tree, label) => walk(tree).find((node) => node.attrs['aria-label'] === label);
  return { context, calls, button, labelled };
}

const rest = { services: ['ntfy', 'Slack'] };
const settings = (extra) => ({ channel: 'webhook', recipient: '', url: '********', service: '', hour: 7, before_due: null, overdue: false, monthly_export: true, collection: false, missing_invoices: false, payment_reminders: false, backup: false, other: false, details: false, paused: false, ...extra });

test('saving keeps a secret address unless a person enters another one', async () => {
  const { context, calls, button, labelled } = harness();
  const form = context.notificationForm({ settings: settings(), history: [], ...rest }, async () => {});
  assert.equal(labelled(form, 'Webhook address').value, '');
  await button(form, 'Save').attrs.onclick({ currentTarget: {} });
  // Who set this up before there was a choice got English messages.
  const { paused, ...expected } = settings({ language: 'en' });
  assert.deepEqual(calls, [['PUT', '/api/notifications', expected]]);
  labelled(form, 'Webhook address').value = 'https://example.com/new';
  assert.deepEqual([...context.bar.connection()], ['webhook', 'https://example.com/new']);
  await button(form, 'Send a test').attrs.onclick();
  assert.deepEqual(calls[1], ['POST', '/api/notifications/test', { ...expected, url: 'https://example.com/new' }]);
  assert.equal(labelled(form, 'Webhook address').value, 'https://example.com/new', 'a test keeps the input');
  context.currentOrg = 'other';
  await assert.rejects(context.bar.test(), /no test was sent/);
  assert.equal(calls.length, 2, 'the other organization gets no test');
});

test('the history explains what may not have arrived', async () => {
  const { context, calls, button } = harness();
  const row = (status, error) => ({ id: status, day: '2026-12-01', status, attempts: 1, error, updated_at: 'now' });
  const form = context.notificationForm({ settings: settings({ paused: true }), history: [row('uncertain', 'No answer'), row('sent', null)], ...rest }, async () => {});
  assert.match(text(form), /paused, because this installation was restored.*May not have arrived.*No answer.*Send again/);
  await button(form, 'Send again').attrs.onclick({ currentTarget: {} });
  assert.deepEqual(calls, [['POST', '/api/notifications/again', { id: 'uncertain' }]]);
  const rust = fs.readFileSync('src/notifications.rs', 'utf8');
  const states = rust.match(/-- (waiting \|.*)/)[1].split(' | ').sort();
  assert.deepEqual(states, Array.from(vm.runInContext('Object.keys(NOTIFICATION_STATUS)', context)).sort());
});

test('email warns without a mail server, and a new address needs a test', async () => {
  const { context, calls, button, labelled } = harness();
  const email = settings({ channel: 'email', url: '', recipient: 'me@example.com' });
  const form = context.notificationForm({ settings: email, history: [], ...rest }, async () => {});
  assert.match(text(form), /mail server warning/);
  assert.equal(context.bar.connection(), null);
  labelled(form, 'Email address').value = 'you@example.com';
  assert.deepEqual([...context.bar.connection()], ['email', 'you@example.com']);
  const switched = context.notificationForm({ settings: settings({ recipient: 'me@example.com' }), history: [], ...rest }, async () => {});
  labelled(switched, 'Channel').value = 'email';
  assert.deepEqual([...context.bar.connection()], ['email', 'me@example.com'], 'a kept address of another channel');
  await button(form, 'Save').attrs.onclick();
  assert.deepEqual([calls.length, calls[0][2].recipient], [1, 'you@example.com']);
  // An address that was entered for another channel is not saved without its test.
  labelled(form, 'Webhook address').value = 'https://example.com/new';
  await button(form, 'Save').attrs.onclick();
  assert.equal(calls.pop()[2].url, '');
  // The form of another organization can still be visible during a switch.
  context.currentOrg = 'other';
  await assert.rejects(button(form, 'Save').attrs.onclick(), /nothing was saved/);
  assert.equal(calls.length, 1);
});

test('a saved service address is kept and never shown', async () => {
  const { context, calls, button, labelled } = harness();
  const form = context.notificationForm({ settings: settings({ channel: 'service', service: '********' }), history: [], ...rest }, async () => {});
  assert.equal(labelled(form, 'Service address').value, '');
  assert.match(text(form), /Supported: ntfy, Slack/);
  await button(form, 'Save').attrs.onclick({ currentTarget: {} });
  assert.equal(calls[0][2].service, '********');
  labelled(form, 'Service address').value = 'ntfy://topic';
  await button(form, 'Save').attrs.onclick({ currentTarget: {} });
  assert.equal(calls[1][2].service, 'ntfy://topic');
  assert.equal(calls[1][2].url, '********');
});

test('loading only the settings does not undo a switch to another organization', async () => {
  const context = vm.createContext({ ...require('./language.cjs'), SOURCES: { settings: '/api/settings', state: '/api/state' }, S: { state: { orgId: 'a' }, pluginSources: [] }, may: () => false, currentOrg: 'b',
    api: async (method, path) => path === '/api/state' ? { orgId: 'c' } : {}, applyTheme() {}, usesFullDocumentList: () => false, localStorage: { setItem() {} } });
  vm.runInContext(source.slice(source.indexOf('async function reload('), source.indexOf('async function switchOrg(')), context);
  await context.reload('settings');
  assert.equal(context.currentOrg, 'b');
  await context.reload('state');
  assert.equal(context.currentOrg, 'c');
});

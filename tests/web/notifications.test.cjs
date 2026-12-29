const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

const source = fs.readFileSync('web/app.js', 'utf8');
const walk = (node) => Array.isArray(node) ? node.flatMap(walk) : node && typeof node === 'object' ? [node, ...node.children.flatMap(walk)] : [];
const text = (tree) => walk(tree).flatMap((node) => node.children.filter((child) => typeof child === 'string')).join(' ');

function harness() {
  const calls = [];
  const h = (tag, attrs = {}, ...children) => ({ tag, attrs: attrs || {}, value: attrs?.value ?? '', children: children.flat(Infinity), addEventListener() {} });
  const checkbox = (label, checked, hint) => Object.assign(h('label', {}, label, hint), { input: { checked } });
  const context = vm.createContext({
    h, currentOrg: 'org', checkbox, inp: (value, attrs) => h('input', { value, ...attrs }), sel: (value, options, attrs) => h('select', { value, ...attrs }),
    field: (label, input) => h('div', {}, label, input), rowItem: (title, hint, control) => h('div', {}, title, hint, control),
    fmtDate: (value) => value, fmtTime: (value) => value, toast() {}, fail(error) { throw error; },
    api: async (method, path, body) => { calls.push([method, path, body && JSON.parse(JSON.stringify(body))]); },
  });
  vm.runInContext(source.slice(source.indexOf('const NOTIFICATION_STATUS ='), source.indexOf('function backupSettings()')), context);
  const button = (tree, label) => walk(tree).find((node) => node.tag === 'button' && node.children.includes(label));
  const labelled = (tree, label) => walk(tree).find((node) => node.attrs['aria-label'] === label);
  return { context, calls, button, labelled };
}

const settings = (extra) => ({ channel: 'webhook', recipient: '', url: '********', hour: 7, before_due: null, overdue: false, monthly_export: true, collection: false, other: false, details: false, paused: false, ...extra });

test('saving keeps a secret address unless a person enters another one', async () => {
  const { context, calls, button, labelled } = harness();
  const form = context.notificationForm({ settings: settings(), history: [], mail_server: true }, async () => {});
  assert.equal(labelled(form, 'Webhook address').value, '');
  await button(form, 'Save').attrs.onclick({ currentTarget: {} });
  const { paused, ...expected } = settings();
  assert.deepEqual(calls, [['PUT', '/api/notifications', expected]]);
  labelled(form, 'Webhook address').value = 'https://example.com/new';
  await button(form, 'Save and send a test').attrs.onclick({ currentTarget: {} });
  assert.equal(calls[1][2].url, 'https://example.com/new');
  assert.equal(calls[2][1], '/api/notifications/test');
  const saved = context.api;
  context.api = async (...args) => { context.currentOrg = 'other'; return saved(...args); };
  await assert.rejects(button(form, 'Save and send a test').attrs.onclick({ currentTarget: {} }), /no test was sent/);
  assert.equal(calls.length, 4, 'the other organization gets no test');
});

test('the history explains what may not have arrived', async () => {
  const { context, calls, button } = harness();
  const row = (status, error) => ({ id: status, day: '2026-12-01', status, attempts: 1, error, updated_at: 'now' });
  const form = context.notificationForm({ settings: settings({ paused: true }), history: [row('uncertain', 'No answer'), row('sent', null)], mail_server: false }, async () => {});
  assert.match(text(form), /paused, because this installation was restored.*May not have arrived.*No answer.*Send again/);
  await button(form, 'Send again').attrs.onclick({ currentTarget: {} });
  assert.deepEqual(calls, [['POST', '/api/notifications/again', { id: 'uncertain' }]]);
  const rust = fs.readFileSync('src/notifications.rs', 'utf8');
  const states = rust.match(/-- (waiting \|.*)/)[1].split(' | ').sort();
  assert.deepEqual(states, Array.from(vm.runInContext('Object.keys(NOTIFICATION_STATUS)', context)).sort());
});

const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

function row(storage) {
  const h = (tag, attrs, ...children) => ({ tag, attrs, children: children.flat() });
  const context = vm.createContext({ ...require('./language.cjs'), h });
  const source = fs.readFileSync('web/app.js', 'utf8');
  vm.runInContext(source.slice(source.indexOf('function credentialStorageRow('), source.indexOf('// ---------- plugins ----------')), context);
  const text = (node) => (node?.children ? node.children.map(text).join(' ') : node ?? '');
  const element = context.credentialStorageRow(storage);
  return { text: text(element), badge: element?.children.at(-1).attrs.class };
}

test('the settings show how credentials are stored', () => {
  const encrypted = row({ status: 'encrypted', source: 'file', problem: null, unreadable: [] });
  assert.match(encrypted.text, /BC_SECRET_KEY_FILE/);
  assert.doesNotMatch(encrypted.text, /Enter them again/);
  assert.equal(encrypted.badge, 'badge green');
  assert.match(row({ status: 'encrypted', source: 'keychain', problem: null, unreadable: [] }).text, /system keychain/);
  assert.equal(row({ status: 'unencrypted', source: null, problem: null, unreadable: [] }).badge, 'badge amber');
});

test('the settings name credentials that cannot be read', () => {
  const replaced = row({ status: 'encrypted', source: 'file', problem: null, unreadable: ['Shop: password'] });
  assert.match(replaced.text, /Enter them again.*Shop: password/s);
  const locked = row({ status: 'locked', source: null, problem: 'BC_SECRET_KEY_FILE is not set.', unreadable: ['Shop: password'] });
  assert.match(locked.text, /BC_SECRET_KEY_FILE is not set\. Provide the key/);
  assert.equal(locked.badge, 'badge red');
});

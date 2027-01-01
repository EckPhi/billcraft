const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

for (const [page, prefix] of [
  ['https://example.com/', ''],
  ['https://example.com/billcraft/', '/billcraft'],
  ['https://example.com/apps/billcraft/#/settings', '/apps/billcraft'],
]) {
  test(`instance paths on ${page}`, () => {
    const context = vm.createContext({ ...require('./language.cjs'), location: { href: page }, URL });
    vm.runInContext(fs.readFileSync('web/paths.js', 'utf8'), context);
    for (const [input, expected] of [
      ['/api/auth', `${prefix}/api/auth`],
      ['/api/backup?documents=true', `${prefix}/api/backup?documents=true`],
      ['/api/documents/1/pdf#toolbar=0', `${prefix}/api/documents/1/pdf#toolbar=0`],
      ['/vnc/ws', `${prefix}/vnc/ws`],
      ['https://external.example.com/path', 'https://external.example.com/path'],
      ['//external.example.com/path', '//external.example.com/path'],
      ['#/settings', '#/settings'],
      ['blob:https://example.com/abc', 'blob:https://example.com/abc'],
    ]) {
      assert.equal(context.instancePath(input), expected);
    }
  });
}

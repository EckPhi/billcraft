const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

const release = { version: '2.14.0', notes: '<b>New</b>', page: 'https://github.com/EckPhi/billcraft/releases/tag/v2.14.0', download: null };
const download = 'https://github.com/EckPhi/billcraft/releases/download/v2.14.0/BillCraft-macOS-arm64.dmg';

function harness() {
  const h = (tag, attrs, ...children) => ({ tag, attrs, children: children.flat() });
  const dialogs = [];
  const context = vm.createContext({ h, rowItem: (...args) => args, modal: (title, body) => dialogs.push({ title, body }) });
  const source = fs.readFileSync('web/app.js', 'utf8');
  vm.runInContext(source.slice(source.indexOf('function newerReleaseNotice('), source.indexOf('function credentialStorageRow(')), context);
  return { context, dialogs, links: () => dialogs.at(-1).body.at(-1).children.filter(Boolean).map((link) => link.attrs.href) };
}

test('a server shows the new version in the sidebar, without a download', () => {
  const app = harness();
  const notice = app.context.newerReleaseNotice(release);
  assert.match(notice.children[0], /2\.14\.0/);
  notice.attrs.onclick();
  assert.equal(app.dialogs[0].body[0].children[0], release.notes, 'notes stay text');
  assert.deepEqual(app.links(), [release.page]);
  assert.equal(app.context.newerReleaseNotice(null), null);
});

test('the desktop app offers the download and has no second notice in the sidebar', () => {
  const app = harness();
  assert.equal(app.context.newerReleaseNotice({ ...release, download }), null);
  const [, text, control] = app.context.versionRow('2.13.0', { ...release, download });
  assert.match(text, /2\.14\.0/);
  control.children.at(-1).attrs.onclick();
  assert.deepEqual(app.links(), [download, release.page]);
});

test('the version row has no button without a new version', () => {
  const [, text, control] = harness().context.versionRow('2.13.0', null);
  assert.equal(text, null);
  assert.equal(control.children.at(-1), null);
});

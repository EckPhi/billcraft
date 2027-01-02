const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

const release = { version: '2.14.0', notes: '<b>New</b>', page: 'https://github.com/EckPhi/billcraft/releases/tag/v2.14.0', desktop: false, download: null };
const download = 'https://github.com/EckPhi/billcraft/releases/download/v2.14.0/BillCraft-macOS-arm64.dmg';

function harness() {
  const h = (tag, attrs, ...children) => ({ tag, attrs, children: children.flat() });
  const dialogs = [];
  const context = vm.createContext({ ...require('./language.cjs'), h, rowItem: (...args) => args, modal: (title, body) => dialogs.push({ title, body }) });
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
  assert.equal(app.context.newerReleaseNotice({ ...release, desktop: true, download }), null);
  const [, text, control] = app.context.versionRow('2.13.0', { ...release, desktop: true, download });
  assert.match(text, /2\.14\.0/);
  control.children.at(-1).attrs.onclick();
  assert.deepEqual(app.links(), [download, release.page]);
});

test('the version row has no button without a new version', () => {
  const [, text, control] = harness().context.versionRow('2.13.0', null);
  assert.equal(text, null);
  assert.equal(control.children.at(-1), null);
});

test('a desktop app without a file for this computer is not treated as a server', () => {
  const app = harness();
  const own = { ...release, desktop: true };
  assert.equal(app.context.newerReleaseNotice(own), null);
  app.context.newerReleaseDialog(own);
  assert.deepEqual(app.links(), [release.page]);
  assert.doesNotMatch(JSON.stringify(app.dialogs[0].body), /Docker/);
});

function windowBar(lang = 'en') {
  const sent = [], elements = {};
  const element = () => ({ hidden: false, attrs: {}, children: [], setAttribute(name, value) { this.attrs[name] = value; }, append(...items) { this.children.push(...items); }, replaceChildren(...items) { this.children = items; } });
  const page = fs.readFileSync('web/desktop.html', 'utf8');
  for (const [, tag, id] of page.matchAll(/<(\w+) [^>]*?\bid="([\w-]+)"/g)) elements[id] = Object.assign(element(), { tag });
  for (const id of ['manage', 'release', 'release-toggle', 'terminal']) elements[id].hidden = true;
  const window = { ipc: { postMessage: (text) => sent.push(JSON.parse(text)) } };
  const context = vm.createContext({ window, document: { documentElement: { lang }, querySelectorAll: () => [], getElementById: (id) => elements[id], createElement: element } });
  vm.runInContext(page.slice(page.indexOf('<script>') + 8, page.indexOf('</script>')), context);
  const show = (newer_release, terminal_command = null) => window.updateState({ instances: [], active: null, default_instance: null, message: '', newer_release, terminal_command });
  return { elements, sent, show };
}

test('the window bar shows the new version and names only the action', () => {
  const { elements: el, sent, show } = windowBar();
  show(null);
  assert.equal(el['release-toggle'].hidden, true);
  show({ ...release, desktop: true, download });
  assert.equal(el['release-toggle'].hidden, false);
  assert.match(el['release-toggle'].textContent, /2\.14\.0/);
  assert.equal(el.notes.textContent, release.notes);
  el['release-toggle'].onclick();
  assert.equal(el.release.hidden, false);
  el.download.onclick();
  el['release-page'].onclick();
  assert.deepEqual(sent.slice(1), [{ action: 'manage', open: true }, { action: 'download_release' }, { action: 'open_release' }]);
  show({ ...release, desktop: true });
  assert.equal(el.download.hidden, true);
  show(null);
  assert.equal(el.release.hidden, true, 'the panel closes when the check is turned off');
  assert.deepEqual(sent.at(-1), { action: 'manage', open: false });
});

test('the window bar is in the language of the system', () => {
  const { elements: el, show } = windowBar('de');
  show({ ...release, desktop: true });
  assert.equal(el['release-toggle'].textContent, 'Version 2.14.0 verfügbar');
  // Each text of the page has a German one, and no German one is left over.
  const page = fs.readFileSync('web/desktop.html', 'utf8');
  const keys = new Set([...page.slice(page.indexOf('const TEXTS'), page.indexOf('} };')).matchAll(/^  "([^"]+)": /gm)].map((m) => m[1]));
  const html = page.slice(page.indexOf('<title>'), page.indexOf('<script>')).replace(/<style>[^]*?<\/style>/, '');
  const shown = [...html.matchAll(/>([^<]*\w[^<]*)</g), ...html.matchAll(/(?:title|aria-label|placeholder)="([^"]+)"/g), ...page.matchAll(/\btr\("([^"]+)"/g)].map((m) => m[1].trim());
  const same = ['BillCraft', '&gt;_', 'https://billcraft.example.com'];
  assert.deepEqual([...new Set(shown)].filter((text) => !keys.has(text) && !same.includes(text)), []);
  assert.deepEqual([...keys].filter((text) => !shown.includes(text)), []);
});

test('the window bar adds and removes the command for the terminal', () => {
  const { elements: el, sent, show } = windowBar();
  const command = { system: 'macos', state: 'missing', removable: false, link: '/usr/local/bin/billcraft', target: null, folder: '/Applications/BillCraft.app/Contents/MacOS', problem: null };
  const view = (changes) => {
    show(null, { ...command, ...changes });
    return [el['terminal-add'].hidden ? null : el['terminal-add'].textContent, !el['terminal-remove'].hidden, !el['terminal-path'].hidden];
  };
  el['terminal-toggle'].onclick();
  assert.equal(el.terminal.hidden, false);
  assert.deepEqual(view({}), ['Add command', false, false]);
  assert.match(el['terminal-hint'].textContent, /\/usr\/local\/bin\/billcraft.*password/);
  el['terminal-add'].onclick();
  assert.deepEqual(view({ state: 'ready', removable: true }), [null, true, false]);
  el['terminal-remove'].onclick();
  assert.deepEqual(sent.slice(-2), [{ action: 'change_path', add: true }, { action: 'change_path', add: false }]);
  assert.deepEqual(view({ state: 'elsewhere', target: '/old/billcraft' }), ['Use this app', false, false]);
  assert.match(el['terminal-state'].textContent, /\/old\/billcraft/);
  assert.deepEqual(view({ state: 'blocked', problem: 'Broken' }), [null, false, false]);
  assert.deepEqual([el['terminal-problem'].hidden, el['terminal-problem'].textContent], [false, 'Broken']);
  // Windows has its own window. Its bar never claims that the command is missing.
  assert.deepEqual(view({ system: 'windows', link: '' }), ['Open environment variables', false, true]);
  assert.equal(el['terminal-state'].textContent, '');
  assert.equal(el['terminal-folder'].value, command.folder);
});

test('the window bar has one open panel', () => {
  const { elements: el, sent, show } = windowBar();
  show({ ...release, desktop: true, download });
  el['manage-toggle'].onclick();
  assert.equal(el.manage.hidden, false);
  el['release-toggle'].onclick();
  assert.deepEqual([el.manage.hidden, el.release.hidden], [true, false]);
  assert.equal(el['manage-toggle'].attrs['aria-expanded'], 'false');
  el['release-toggle'].onclick();
  assert.equal(el.release.hidden, true);
  assert.deepEqual(sent.at(-1), { action: 'manage', open: false });
});

test('polling replaces only the notice, and only when it changes', () => {
  const app = harness();
  const place = { textContent: '', drawn: [], replaceChildren(...items) { this.drawn.push(items.length); this.textContent = items.map((item) => item.textContent).join(''); } };
  const h = app.context.h;
  Object.assign(app.context, { S: { state: { newerRelease: release } }, $: () => place,
    h: (...args) => { const node = h(...args); node.textContent = node.children.join(''); return node; } });
  app.context.showNewerRelease();
  app.context.showNewerRelease();
  assert.match(place.textContent, /2\.14\.0/);
  app.context.S.state.newerRelease = null;
  app.context.showNewerRelease();
  assert.deepEqual(place.drawn, [1, 0]);
  app.context.$ = () => null;
  app.context.showNewerRelease();
});

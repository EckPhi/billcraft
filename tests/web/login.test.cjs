const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

function harness() {
  const inputs = [], timers = new Map(), requests = [];
  let timerId = 0;
  const root = { replaceChildren(...children) { this.children = children; } };
  const document = { activeElement: null, documentElement: { dataset: {} },
    querySelector: (selector) => selector === '#root' ? root : null,
    querySelectorAll: () => [],
  };
  const context = vm.createContext({ ...require('./language.cjs'),
    document, window: { addEventListener() {} }, console,
    localStorage: { getItem: () => '', setItem() {}, removeItem() {} },
    location: { hash: '#/collect' }, FormData: class {},
    instancePath: (path) => path,
    setTimeout: (callback) => { timers.set(++timerId, callback); return timerId; },
    clearTimeout: (id) => timers.delete(id),
    fetch: async (path) => { requests.push(path); return { status: 401 }; },
  });
  const source = fs.readFileSync('web/app.js', 'utf8');
  vm.runInContext(source.slice(0, source.lastIndexOf('start();')), context);
  context.h = (tag, attrs = {}, ...children) => {
    const listeners = {};
    const el = { tagName: tag.toUpperCase(), value: attrs.value || '', children,
      addEventListener(type, handler) { listeners[type] = handler; },
      focus() { document.activeElement = this; },
      keydown(key) { return listeners.keydown({ key }); },
    };
    if (attrs.type === 'checkbox') context.stay = Object.assign(el, { checked: attrs.checked });
    else if (tag === 'input') inputs.push(el);
    return el;
  };
  return { context, inputs, timers, requests, root };
}

test('concurrent unauthorized requests preserve the password and focus', async () => {
  const app = harness();
  await assert.rejects(app.context.api('GET', '/api/state'), /Please sign in/);
  const password = app.inputs[0];
  password.value = 'part of a long password';
  const login = app.root.children[0];
  await Promise.allSettled([
    app.context.api('GET', '/api/run'), app.context.api('GET', '/api/settings'),
  ]);
  assert.equal(app.root.children[0], login);
  assert.equal(app.context.document.activeElement, password);
  assert.equal(password.value, 'part of a long password');
  app.context.render();
  assert.equal(app.root.children[0], login, 'navigation must preserve the login form');
});

test('an expired session stops polling until sign-in', async () => {
  const app = harness();
  await app.context.poll();
  assert.equal(app.inputs.length, 1);
  assert.equal(app.timers.size, 0, 'unauthorized polling must not schedule another refresh');
  const count = app.requests.length;
  await app.context.poll();
  assert.equal(app.requests.length, count, 'polling stays paused on the login screen');
});

test('showing login cancels an already scheduled poll', () => {
  const app = harness();
  vm.runInContext('pollTimer = setTimeout(poll, 6000)', app.context);
  app.context.showLogin();
  assert.equal(app.timers.size, 0);
});

test('successful sign-in renders the app and resumes polling', async () => {
  const app = harness();
  app.context.showLogin();
  let renders = 0;
  app.context.fetch = async () => ({ json: async () => ({ required: true, signedIn: true }) });
  app.context.reload = async () => vm.runInContext('S.state = { running: false }', app.context);
  app.context.applyHash = () => {};
  app.context.render = () => {
    assert.equal(vm.runInContext('loginVisible', app.context), false);
    renders++;
  };
  await app.context.start();
  // start launches the first poll without waiting for it.
  await new Promise(setImmediate);
  assert.equal(renders, 1);
  assert.equal(app.timers.size, 1);
  app.context.showLogin();
  assert.equal(app.inputs.length, 2, 'a later session expiry can show a fresh login');
  assert.equal(app.timers.size, 0);
});

test('a successful poll already in flight cannot overwrite a new login screen', async () => {
  const app = harness();
  vm.runInContext('S.state = { running: false }', app.context);
  let completeReload;
  app.context.reload = () => new Promise((resolve) => { completeReload = resolve; });
  const polling = app.context.poll();
  app.context.showLogin();
  const login = app.root.children[0];
  completeReload();
  await polling;
  assert.equal(app.root.children[0], login);
  assert.equal(app.timers.size, 0);
});

test('an administrator without a second step only sees its setup', async () => {
  const app = harness();
  app.context.passkeysWork = () => false;
  app.context.showLogin();
  const login = app.root.children[0];
  let reloads = 0;
  app.context.reload = async () => { reloads++; };
  app.context.fetch = async () => ({ json: async () => ({ required: true, signedIn: true, needsSecondStep: true }) });
  await app.context.start();
  const setup = app.root.children[0];
  assert.notEqual(setup, login, 'the setup replaces the login form');
  assert.equal(reloads, 0);
  assert.equal(app.timers.size, 0);
  // The session can end while the setup is open.
  app.context.fetch = async () => ({ status: 401 });
  await assert.rejects(app.context.api('GET', '/api/account/devices'), /Please sign in/);
  assert.notEqual(app.root.children[0], setup, 'the login form replaces the setup');
});

test('a refused request opens the setup of the second step', async () => {
  const app = harness();
  const refused = { error: 'Set one up first', needsSecondStep: true };
  app.context.fetch = async () => ({ status: 403, ok: false, text: async () => JSON.stringify(refused) });
  await assert.rejects(app.context.api('GET', '/api/state'), /Set one up first/);
  assert.equal(vm.runInContext('loginVisible', app.context), 'setup');
});

test('the server password leads to a sign-in of their own', async () => {
  const app = harness();
  app.context.showLogin();
  app.context.fetch = async () => ({ json: async () => ({ required: true, signedIn: true, needsAdministrator: true }) });
  await app.context.start();
  assert.equal(vm.runInContext('loginVisible', app.context), 'administrator');
  const [name, password, again] = app.inputs.slice(-3);
  const sent = [];
  app.context.toast = (message) => sent.push(message);
  app.context.api = async (method, path, body) => { sent.push([path, JSON.stringify(body)]); };
  app.context.fetch = async () => ({ json: async () => ({ required: true, signedIn: true, needsSecondStep: true }) });
  app.context.passkeysWork = () => false;
  name.value = 'Anna'; password.value = 'long enough'; again.value = 'different';
  const press = async (input) => { input.keydown('Enter'); await new Promise(setImmediate); };
  await press(again);
  assert.deepEqual(sent, ['The passwords are different']);
  again.value = 'long enough';
  await press(again);
  assert.deepEqual(sent[1], ['/api/administrator', '{"name":"Anna","password":"long enough"}']);
  assert.equal(vm.runInContext('loginVisible', app.context), 'setup');
});

test('the login page follows what changed since the page was opened', async () => {
  const app = harness();
  const auth = { required: true, signedIn: false, people: true, serverPassword: false };
  app.context.fetch = async (path) => path === '/api/auth' ? { json: async () => auth } : { status: 401 };
  await assert.rejects(app.context.api('GET', '/api/state'), /Please sign in/);
  await new Promise(setImmediate);
  // First only the password, then also the name.
  assert.equal(app.inputs.length, 3);
});

test('the language of a person and of the browser come together', async () => {
  const app = harness(), kept = new Map(), marks = new Map(), sent = [];
  const storage = (map) => ({ getItem: (key) => map.get(key) ?? null, setItem: (key, value) => map.set(key, value), removeItem: (key) => map.delete(key) });
  let reloads = 0;
  Object.assign(app.context, {
    localStorage: storage(kept), sessionStorage: storage(marks), applyHash() {}, render() {},
    fetch: async () => ({ json: async () => ({ required: true, signedIn: true }) }),
    api: async (...request) => { sent.push(JSON.parse(JSON.stringify(request))); },
  });
  app.context.location.reload = () => { reloads++; };
  const open = async (saved, browser) => {
    Object.assign(app.context, { language: browser || 'en', chosenLanguage: browser });
    app.context.reload = async () => vm.runInContext(`S.state = { person: { language: ${JSON.stringify(saved)} } }`, app.context);
    [reloads, sent.length] = [0, 0];
    kept.clear();
    await app.context.start();
    return [reloads, kept.get('billcraft-language'), sent[0]?.[2].language];
  };
  assert.deepEqual(await open('', undefined), [0, undefined, undefined]);
  assert.deepEqual(await open('xx', undefined), [0, undefined, undefined]);
  assert.deepEqual(await open('en', 'en'), [0, undefined, undefined]);
  assert.deepEqual(await open('de', 'en'), [1, 'de', undefined], 'chosen on another device');
  assert.deepEqual(await open('', 'de'), [0, undefined, 'de'], 'saved for the other devices');
  marks.set('billcraft-language-chosen', 'yes');
  assert.deepEqual(await open('en', 'de'), [0, undefined, 'de'], 'chosen on the sign-in page');
  assert.equal(marks.size, 0);

  const choose = async () => {
    [reloads, sent.length] = [0, 0];
    let changed;
    app.context.sel = (value, _options, attrs) => { changed = attrs.onchange; return { value }; };
    const choice = app.context.languageChoice();
    choice.value = 'en';
    await changed();
    return [reloads, sent.length, marks.size];
  };
  assert.deepEqual(await choose(), [1, 1, 0]);
  // The session ended, and the earlier state is still there.
  vm.runInContext('loginVisible = "login"', app.context);
  assert.deepEqual(await choose(), [1, 0, 1]);

  const asked = [];
  app.context.modal = (...dialog) => asked.push(dialog);
  vm.runInContext('S.ui.inboxInvoiceDrafts.set("org/invoice", {})', app.context);
  assert.equal((await choose())[0], 0, 'unsaved changes are not dropped without a question');
  assert.equal(asked.length, 1);
});

test('the sign-in page sends whether to stay signed in, and the desktop app stays by default', async () => {
  for (const desktop of [false, true]) {
    const app = harness();
    if (desktop) app.context.window.billcraftDesktopApp = true;
    const sent = [];
    app.context.fetch = (path, options) => { sent.push(JSON.parse(options.body)); return new Promise(() => {}); };
    app.context.showLogin();
    const [password] = app.inputs, { stay } = app.context;
    assert.equal(stay.checked, desktop);
    stay.checked = true;
    password.value = 'secret';
    password.keydown('Enter');
    await new Promise(setImmediate);
    assert.equal(sent[0].stay, true);
    assert.equal(sent[0].desktop_app, desktop);
  }
});

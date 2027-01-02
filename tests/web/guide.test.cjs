const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

/** Loads web/guide.js for a person. `seen` is what they or their browser remember. */
function load({ role = 'admin', rights = [], version = '2.17.0', person = {}, seen = '' } = {}) {
  const calls = [], stored = { 'billcraft-guide': seen };
  const can = (wanted) => role === 'admin' || wanted !== 'admin';
  const context = vm.createContext({ ...require('./language.cjs'), can,
    may: (right) => can('admin') || rights.includes(right), opens: () => can('admin'),
    S: { state: { version, passwordProtected: !!person, person: person && { id: 'p1', guide: seen, ...person } } },
    localStorage: { getItem: (key) => stored[key] ?? null, setItem: (key, value) => { stored[key] = value; } },
    api: async (...call) => { calls.push(call); }, fail: (error) => { throw error; }, $: () => null,
    h: (tag, attrs, ...children) => ({ tag, attrs, children }),
  });
  vm.runInContext(`${fs.readFileSync('web/guide.js', 'utf8')}
    this.guide = { welcomeStops, newStops, forThisPerson, stopsSince, guideSeen, keepGuideSeen, guideOffer, newerVersion, markedBox, guideArrow };`, context);
  return { ...context.guide, calls, stored, context };
}
const buttons = (node) => node?.tag === 'button' ? [node] : [node?.children].flat(Infinity).filter(Boolean).flatMap((child) => child.tag ? buttons(child) : []);

test('people see only the stops they can open', () => {
  const paths = (options) => { const guide = load(options); return guide.forThisPerson(guide.welcomeStops()).map((stop) => stop.path); };
  assert.equal(paths().length, 9);
  assert.deepEqual([...paths({ role: 'reader' })], ['#/collect', '#/inbox', '#/invoices', '#/attention', '#/vendors', '#/invoices']);
  assert.equal(paths({ role: 'editor', rights: ['integrations:change'] }).length, 7);
});

test('versions are compared by their numbers', () => {
  const { newerVersion } = load();
  assert.ok(newerVersion('2.17.0', '2.9.3'));
  assert.ok(newerVersion('2.17.0', ''));
  assert.ok(!newerVersion('2.17.0', '2.17.0-test.5'));
  assert.ok(!newerVersion('2.16.9', '2.17.0'));
});

test('a new person gets the welcome guide once, also after they refuse it', async () => {
  const guide = load();
  const offer = guide.guideOffer();
  assert.equal(offer.attrs['aria-label'], 'A quick look around?');
  buttons(offer).at(-1).attrs.onclick();
  await null;
  assert.deepEqual(JSON.parse(JSON.stringify(guide.calls)), [['PUT', '/api/account/guide', { version: '2.17.0' }]]);
  assert.equal(guide.guideOffer(), null);
  // An answer that the server sent before does not bring it back.
  guide.context.S.state = { ...guide.context.S.state, person: { id: 'p1', guide: '' } };
  assert.equal(guide.guideOffer(), null);
});

test('after an update, only the stops of newer versions are offered', () => {
  assert.equal(load({ seen: '2.16.0' }).guideOffer().attrs['aria-label'], 'New in BillCraft');
  assert.equal(load({ seen: '2.17.0', version: '2.18.0' }).stopsSince('2.17.0').some((stop) => stop.version === '2.17.0'), false);
  // A feature of the next version is not announced before it is there.
  assert.equal(load({ seen: '2.15.0', version: '2.16.0' }).guideOffer(), null);
});

test('without a sign-in, the browser remembers the guide', async () => {
  const guide = load({ person: null });
  await guide.keepGuideSeen();
  assert.equal(guide.stored['billcraft-guide'], '2.17.0');
  assert.equal(guide.calls.length, 0);
  assert.equal(guide.guideOffer(), null);
});

test('every new stop names the version that brings it', () => {
  for (const stop of load().newStops()) assert.match(stop.version, /^\d+\.\d+\.\d+$/);
});

test('the arrow is curved on every side, also when the target is right in front of the card', () => {
  const { guideArrow } = load();
  const card = { left: 480, top: 600, right: 880, bottom: 760, width: 400, height: 160 };
  const boxes = {
    above: { x: 280, y: 40, w: 1060, h: 200 }, 'small above': { x: 670, y: 40, w: 20, h: 20 }, close: { x: 280, y: 40, w: 1060, h: 516 },
    left: { x: 10, y: 670, w: 40, h: 20 }, right: { x: 1000, y: 600, w: 100, h: 160 }, below: { x: 480, y: 820, w: 400, h: 60 },
  };
  for (const [name, box] of Object.entries(boxes)) {
    const numbers = guideArrow(box, card).match(/-?[\d.]+/g).map(Number);
    const [x1, y1] = numbers, [x2, y2] = numbers.slice(-2);
    assert.ok(Math.min(Math.abs(x1 - x2), Math.abs(y1 - y2)) >= 30, `${name}: ${numbers}`);
  }
});

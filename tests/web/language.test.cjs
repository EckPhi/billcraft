const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const { load, texts } = require('./language.cjs');

const shown = texts(fs.readFileSync('web/app.js', 'utf8'));
const placeholders = (text) => [...new Set(text.match(/\{\d+\}/g))].sort().join();

test('the texts of the interface are found, also inside of other texts', () => {
  const found = (source) => texts(source).map(({ key }) => key);
  assert.deepEqual(found('tr("A \\"b\\""); tr(\n  "next line")'), ['A "b"', 'next line']);
  assert.deepEqual(found('tr`One ${x ? tr`two ${y}` : "}`"} three`; trParts`See ${h("a", {}, tr("four"))}.`'), ['One {0} three', 'two {0}', 'See {0}.', 'four']);
  assert.deepEqual(found('tr`a ${s.replace(/["`/}]/g, "") /* it\'s */ + 4 / 2} b`'), ['a {0} b']);
  assert.deepEqual(texts('trn(n["a", 1], "{0} day", "{0} days", n)'), [{ key: '{0} days', one: '{0} day' }]);
  assert.throws(() => texts('\ntr(x ? "A" : "B")'), /app\.js:2: .*written out/);
  assert.throws(() => texts('tr`a ${b`'), /no end/);
  assert.ok(shown.length > 200);
});

for (const [code, translations] of Object.entries(load().TRANSLATIONS)) {
  test(`every text has a translation with the same values: ${code}`, () => {
    for (const { key, one } of shown) {
      const translation = translations[key];
      assert.ok(translation, `web/languages/${code}.js has no translation of "${key}"`);
      assert.equal(typeof translation === 'object', one !== undefined, `"${key}" needs ${one ? 'one text per number form' : 'a single text'}`);
      for (const [form, text] of typeof translation === 'object' ? Object.entries(translation) : [['', translation]]) {
        assert.ok(text.trim(), key);
        // "1 day" may leave out the number.
        if (form === 'one') assert.ok((text.match(/\{\d+\}/g) || []).every((value) => key.includes(value)), key);
        else assert.equal(placeholders(text), placeholders(key), key);
        // Some texts are parts of a line and bring their own spaces.
        assert.deepEqual(text.match(/^ *| *$/g), key.match(/^ *| *$/g), key);
      }
      if (one !== undefined) assert.ok(translation.other, key);
    }
    const used = new Set(shown.map(({ key }) => key));
    assert.deepEqual(Object.keys(translations).filter((key) => !used.has(key)), [], 'translations of texts that no longer exist');
  });
}

test('a saved choice decides, and German is not offered yet', () => {
  assert.equal(load(['de-AT', 'en']).language, 'en');
  assert.equal(load(['de-AT', 'en']).locale, undefined);
  const german = load(['en-AT'], 'de');
  assert.equal(german.language, 'de');
  assert.equal(german.locale, 'de-AT');
  assert.equal(german.document.documentElement.lang, 'de');
  assert.equal(load(['de-CH', 'en-US'], 'de').locale, 'de-CH');
  assert.equal(load([], 'de').locale, 'de');
});

test('texts with values, numbers and elements', () => {
  const { tr, trn, trParts } = load([], 'de');
  const name = '{1} $&';
  assert.equal(tr('Save'), 'Speichern');
  assert.equal(tr`Edit ${name}`, '{1} $& bearbeiten');
  assert.equal(trn(1, '{0} document added', '{0} documents added', 1), '1 Dokument hinzugefügt');
  assert.equal(trn(0, '{0} document added', '{0} documents added', 0), '0 Dokumente hinzugefügt');
  const link = {};
  const parts = trParts`You use BillCraft without a sign-in. Administrators can give each person their own access under ${link}.`;
  assert.equal(parts.length, 3);
  assert.equal(parts[1], link);
  assert.match(parts[0], /unter $/);
});

test('a text without a translation appears in English', () => {
  const { tr, trn, trParts } = load([], 'de');
  assert.equal(tr`Not ${'yet'} translated`, 'Not yet translated');
  assert.equal(trn(1, '{0} new word', '{0} new words', 1), '1 new word');
  assert.equal(trn(2, '{0} new word', '{0} new words', 2), '2 new words');
  assert.deepEqual([...trParts`New ${'word'}`], ['New ', 'word', '']);
  // A language that this version does not know.
  assert.equal(load([], 'xx').tr('Save'), 'Save');
});

test('no sentence in the web interface is left without a translation function', () => {
  const source = fs.readFileSync('web/app.js', 'utf8').replace(/^\s*(\/\/|\/?\*).*$/gm, '');
  const known = new Set(texts(source).flatMap(({ key, one }) => [key, one]));
  // The server sends these, and the code compares them.
  const server = ['Unknown organization', 'Needs sign-in'];
  const code = ['Bearer ${s.mcp.token}'];
  const left = [...source.matchAll(/"([A-Z][a-z’']+ [^"\n]*)"/g)].map(([, text]) => text).filter((text) => !known.has(text) && !server.includes(text));
  left.push(...[...source.matchAll(/(?<!\b(?:tr|trParts))`([A-Z][a-z]+ [^`\n]*)/g)].map(([, text]) => text).filter((text) => !code.includes(text)));
  assert.deepEqual(left, []);
});

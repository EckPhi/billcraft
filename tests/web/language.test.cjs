const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const { load, texts } = require('./language.cjs');

const shown = ['web/app.js', 'web/guide.js'].flatMap((file) => texts(fs.readFileSync(file, 'utf8')));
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

for (const [code, messages] of Object.entries(load().MESSAGES)) {
  test(`every translated message exists in the server and keeps its values: ${code}`, () => {
    const files = ['src', 'exporters/src', 'exporters/manifests', 'ocr-plugins/manifests'].flatMap((folder) =>
      fs.readdirSync(folder, { recursive: true }).filter((file) => /\.(rs|json)$/.test(file)).map((file) => `${folder}/${file}`));
    const source = files.map((file) => fs.readFileSync(file, 'utf8')).join('\n')
      .replace(/\\\r?\n\s*/g, '').replace(/\\"/g, '"');
    for (const [key, text] of Object.entries(messages)) {
      assert.ok(text.trim(), key);
      assert.equal(placeholders(text.replace(/\{[+#]/g, '{')), placeholders(key), key);
      // The code puts some messages together, with these words as values.
      const words = /\{\d+\}|^1 (?=[a-z])|(?<=The |A |a |same |Enter a )(?:heading|file name|payee|IBAN|reference|remittance text|amount to pay|payment|refund|tag|group|collector|data provider|ERP plugin|exporter|text recognition plugin)\b|(?<=expected around \{1\} did not arrive\. The last one)|(?<=so it looks like \{1\})|(?<=^Could not read )the (?=plugins$|bank data$|ERP |monthly exports$|backups$)|(?<=already saved as \{1\})/;
      for (const part of key.split(words)) {
        const own = part.replace(/^The (?= invoice)/, '').trim();
        assert.ok(own.length < 4 || source.includes(own), `no message in src/ for "${key}"`);
      }
    }
  });
}

test('messages from the server, with their values filled in', () => {
  const { serverText } = load([], 'de');
  assert.equal(serverText('Unknown vendor'), 'Unbekannter Lieferant');
  assert.equal(serverText('Collecting from Power $& Co. failed'), 'Das Abholen von Power $& Co. ist fehlgeschlagen');
  // A message inside of a message, and a failure with its cause.
  assert.equal(serverText('It is headed “Quote 7”, so it looks like a quote, but it prints a total.'),
    'Die Überschrift „Quote 7“ deutet auf ein Angebot hin, aber das Dokument nennt einen Gesamtbetrag.');
  assert.equal(serverText('Archive: Collecting invoices failed. The mail server did not answer in time'),
    'Archive: Das Abholen der Rechnungen ist fehlgeschlagen. Der Mailserver hat nicht rechtzeitig geantwortet');
  assert.equal(serverText('The exporter paper.less is not installed. Used by A, B'), 'Der Exporter paper.less ist nicht installiert. Verwendet von A, B');
  assert.equal(serverText('The monthly invoice expected around 2026-12-01 did not arrive. The last one is from 2026-11-01. Collecting from Hetzner failed'),
    'Die monatliche Rechnung, die um den 01.12.2026 erwartet wurde, ist nicht angekommen. Die letzte ist vom 01.11.2026. Das Abholen von Hetzner ist fehlgeschlagen');
  // Names stay, also if they are the same as a message.
  assert.equal(serverText('Left out because of the tag Unpaid'), 'Wegen des Schlagworts Unpaid ausgelassen');
  assert.equal(serverText('Choices loaded (Account: 3 choices; Team: 2 choices)'), 'Auswahl geladen (Account: 3 Möglichkeiten; Team: 2 Möglichkeiten)');
  assert.equal(serverText('Printed OCR is unavailable. Showing local QR evidence.'), 'Die Texterkennung ist nicht verfügbar. Sie sehen die Werte aus dem lokalen QR-Scan.');
  assert.equal(serverText('Skipped a.pdf: the same file is already saved as R-1 from Acme (2026-12-01, ID x), in the trash'), 'a.pdf übersprungen: Dieselbe Datei ist schon im Papierkorb, als R-1 von Acme (01.12.2026, ID x)');
  assert.equal(serverText('Power Inc. has not collected invoices since 2026-11-20'), 'Power Inc. hat seit 20.11.2026 keine Rechnungen abgeholt');
  assert.equal(serverText('The export to 2026-00-15 failed'), 'Der Export nach 2026-00-15 ist fehlgeschlagen');
  assert.equal(serverText('Archive, 2026-11: 1 invoice is blocked. 2 payments are not confirmed'), 'Archive, 2026-11: 1 Rechnung ist blockiert. 2 Zahlungen sind nicht bestätigt');
  // With or without the full stop.
  assert.equal(serverText('The ERP connection changed.'), 'Die ERP-Verbindung hat sich geändert.');
  assert.equal(serverText('The invoice is already paid'), 'Die Rechnung ist schon bezahlt');
  // What another server said stays.
  assert.equal(serverText('Sending failed: 550 mailbox full'), 'Senden fehlgeschlagen: 550 mailbox full');
  for (const other of ['constructor', '', null, undefined, 'a\nb']) assert.equal(serverText(other), other);
  assert.equal(load().serverText('Unknown vendor'), 'Unknown vendor');
});

test('a message is found behind a name and before another message', () => {
  const { serverText, MESSAGES } = load([], 'de');
  for (const [key, text] of Object.entries(MESSAGES.de).filter(([key]) => key.includes(' ') && !key.includes('{'))) {
    const [message, german] = [key, text].map((entry) => entry.replace(/\.$/, ''));
    assert.equal(serverText(`Archive, 2026-11: ${message}. Something else`), `Archive, 2026-11: ${german}. Something else`);
  }
});

test('a saved choice decides, then the first known language of the browser, then English', () => {
  assert.equal(load(['de-AT', 'en']).language, 'de');
  assert.equal(load(['fr-FR', 'en-US', 'de']).language, 'en');
  assert.equal(load(['fr-FR']).language, 'en');
  assert.equal(load(['de-AT'], 'en').language, 'en');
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

test('a plugin brings its own texts, but cannot change those of BillCraft or other plugins', () => {
  const { pluginText, serverText, usePluginMessages } = load([], 'de');
  const plugin = { translations: { de: {
    'API token': 'API-Token', Folder: 'Mappe', 'Not a text': 5, 'Unknown organization': 'Falsch', 'Lost {0}': 'Ohne Wert', '{0}': '{+0}',
    'Sent without the tags {0}. {1}': 'Ohne die Schlagwörter {0} gesendet. {+1}', 'The user may not view tags': 'Der Benutzer darf Schlagwörter nicht ansehen',
  } } };
  assert.equal(pluginText('API token', plugin), 'API-Token');
  assert.equal(pluginText('Folder', plugin), 'Mappe');
  assert.equal(pluginText('Folder', {}), 'Ordner');
  assert.equal(pluginText('Not a text', plugin), 'Not a text');
  assert.equal(pluginText(undefined, undefined), undefined);
  usePluginMessages([{ definition: plugin }, { definition: {} }, {}]);
  assert.equal(pluginText('API token', {}), 'API token');
  assert.equal(serverText('Paperless: Sent without the tags A, B. The user may not view tags'), 'Paperless: Ohne die Schlagwörter A, B gesendet. Der Benutzer darf Schlagwörter nicht ansehen');
  assert.equal(serverText('Lost A'), 'Lost A');
  assert.equal(serverText('Something else'), 'Something else');
  assert.notEqual(serverText('Unknown organization'), 'Falsch');
});

test('the included plugins have a translation for each text', () => {
  for (const code of Object.keys(load().MESSAGES)) {
    const { pluginText } = load([], code);
    for (const folder of ['exporters/manifests', 'ocr-plugins/manifests']) for (const file of fs.readdirSync(folder)) {
      const plugin = JSON.parse(fs.readFileSync(`${folder}/${file}`, 'utf8'));
      const texts = [plugin.name === 'Webhook' || plugin.local ? '' : plugin.name, plugin.description, plugin.about, ...[...plugin.fields || [], ...plugin.settings || []].flatMap((field) => [field.label, field.hint])];
      for (const text of texts.filter(Boolean)) assert.notEqual(pluginText(text, plugin), text, `${file}: ${text}`);
    }
  }
});

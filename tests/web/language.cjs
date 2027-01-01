// The translation functions of web/language.js for tests that load only a part of web/app.js.
const fs = require('node:fs');
const vm = require('node:vm');

/** What a browser with these languages gets. `saved` is the language someone chose before. */
function load(languages = ['en-US'], saved = null) {
  const document = { documentElement: {} };
  const context = vm.createContext({ document, navigator: { languages }, localStorage: { getItem: () => saved } });
  for (const file of ['web/language.js', 'web/languages/de.js', 'web/languages/messages.de.js']) vm.runInContext(fs.readFileSync(file, 'utf8'), context);
  return { ...vm.runInContext('({ tr, trn, trParts, midSentence, listText, locale, language, LANGUAGES, chosenLanguage, serverText, pluginText, usePluginMessages, TRANSLATIONS, MESSAGES })', context), document };
}

/** All texts that web/app.js shows through the translation functions, as the keys of a translation. */
function texts(source) {
  const found = [];
  const fail = (at, problem) => { throw new Error(`web/app.js:${source.slice(0, at).split('\n').length}: ${problem}`); };
  const closing = { '(': ')', '[': ']', '{': '}' };
  // Each function takes the place where something starts and returns the place after it.
  const until = (at, pattern) => {
    pattern.lastIndex = at;
    return pattern.exec(source) ? pattern.lastIndex : fail(at, 'this has no end');
  };
  const quoted = (at) => until(at, /(["'])(?:\\[^]|(?!\1)[^\\\n])*\1/y);
  const template = (at, key = { text: '', values: 0 }) => {
    for (let start = at + 1, end = start; ;) {
      if (end >= source.length) fail(at, 'this template has no end');
      const closes = source[end] === '`', value = source.startsWith('${', end);
      if (closes || value) key.text += vm.runInNewContext(`\`${source.slice(start, end)}\``);
      if (closes) return end + 1;
      if (value) {
        key.text += `{${key.values++}}`;
        start = end = code(end + 2, '}') + 1;
      } else end += source[end] === '\\' ? 2 : 1;
    }
  };
  /** Goes to the next of the characters in `ends` that is not inside of something else. */
  const code = (at, ends) => {
    for (let i = at; i < source.length;) {
      const char = source[i];
      if (ends.includes(char)) return i;
      if (char === '`') i = template(i);
      else if (char === '"' || char === "'") i = quoted(i);
      else if (source.startsWith('//', i)) i = source.indexOf('\n', i);
      else if (source.startsWith('/*', i)) i = source.indexOf('*/', i) + 2;
      // A slash after a value divides, and otherwise starts a regular expression.
      else if (char === '/' && /(?:[(,=:[!&|?{};]|=>|return)\s*$/.test(source.slice(Math.max(0, i - 20), i))) i = until(i, /\/(?:\\.|\[(?:\\.|[^\]\\\n])*\]|[^/\\\n[])+\//y);
      else if (closing[char]) i = code(i + 1, closing[char]) + 1;
      else i += 1;
    }
    return fail(at, 'this has no end');
  };
  const literal = (at) => {
    const start = at + source.slice(at).match(/^\s*/)[0].length;
    if (source[start] !== '"' && source[start] !== "'") fail(start, 'the text of a translation has to be written out here');
    const end = quoted(start);
    return [vm.runInNewContext(source.slice(start, end)), end];
  };
  for (const match of source.matchAll(/(?<![\w.$]|function )(tr|trn|trParts)([(`])/g)) {
    const [, name, opening] = match, at = match.index + name.length;
    if (opening === '`') {
      const key = { text: '', values: 0 };
      template(at, key);
      found.push({ key: key.text });
    } else if (name === 'trn') {
      const [one, next] = literal(code(at + 1, ',') + 1);
      found.push({ key: literal(code(next, ',') + 1)[0], one });
    } else found.push({ key: literal(at + 1)[0] });
  }
  return found;
}

const { tr, trn, trParts, midSentence, listText, locale, language, LANGUAGES, chosenLanguage, serverText, pluginText, usePluginMessages } = load();
module.exports = { tr, trn, trParts, midSentence, listText, locale, language, LANGUAGES, chosenLanguage, serverText, pluginText, usePluginMessages };
Object.defineProperties(module.exports, { load: { value: load }, texts: { value: texts } });

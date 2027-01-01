// The translation functions of web/language.js for tests that load only a part of web/app.js.
const fs = require('node:fs');
const vm = require('node:vm');

/** What a browser with these languages gets. `saved` is the language someone chose before. */
function load(languages = ['en-US'], saved = null) {
  const document = { documentElement: {} };
  const context = vm.createContext({ document, navigator: { languages }, localStorage: { getItem: () => saved } });
  for (const file of ['web/language.js', 'web/languages/de.js']) vm.runInContext(fs.readFileSync(file, 'utf8'), context);
  return { ...vm.runInContext('({ tr, trn, trParts, locale, language, TRANSLATIONS })', context), document };
}

/** All texts that web/app.js shows through the translation functions, as the keys of a translation. */
function texts(source) {
  const found = [];
  const quoted = (at) => {
    let end = at + 1;
    while (source[end] !== source[at]) end += source[end] === '\\' ? 2 : 1;
    return [vm.runInNewContext(source.slice(at, end + 1)), end + 1];
  };
  // Texts inside of values are found on their own.
  const template = (at) => {
    let key = '', start = at + 1, end = start, values = 0;
    const part = () => vm.runInNewContext(`\`${source.slice(start, end)}\``);
    while (source[end] !== '`') {
      if (source.startsWith('${', end)) {
        key += `${part()}{${values++}}`;
        end = start = expression(end + 2);
      } else end += source[end] === '\\' ? 2 : 1;
    }
    return [key + part(), end + 1];
  };
  const expression = (at) => {
    for (let depth = 1; ; ) {
      if (source[at] === '`') at = template(at)[1];
      else if (source[at] === '"' || source[at] === "'") at = quoted(at)[1];
      else {
        depth += source[at] === '{' ? 1 : source[at] === '}' ? -1 : 0;
        at += 1;
        if (!depth) return at;
      }
    }
  };
  for (const match of source.matchAll(/(?<![\w.])(tr|trParts)`|(?<![\w.])tr\((?=["'])/g)) {
    const at = match.index + match[0].length;
    found.push({ key: (match[1] ? template(at - 1) : quoted(at))[0] });
  }
  for (const match of source.matchAll(/(?<![\w.]|function )trn\(/g)) {
    // trn(count, "one", "other", ...): the count has no quotes.
    const one = source.indexOf('"', match.index), [oneText, next] = quoted(one);
    found.push({ key: quoted(source.indexOf('"', next))[0], one: oneText });
  }
  return found;
}

const { tr, trn, trParts, locale } = load();
module.exports = { tr, trn, trParts, locale };
Object.defineProperties(module.exports, { load: { value: load }, texts: { value: texts } });

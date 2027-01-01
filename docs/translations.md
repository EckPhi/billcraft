# Translating BillCraft

The web interface is written in English. The English text in `web/app.js` is the key of its translation in `web/languages/<code>.js`. A text without a translation appears in English.

People choose their language under **Your account**, **Settings** or on the sign-in page. BillCraft saves it with their sign-in, so that it applies on their other devices too. Without a sign-in, the browser remembers it. Until someone chooses a language, BillCraft is English, or in the language that was last used in the browser.

German covers the web interface. Messages from the server and texts of plugins are still English.

## Add or change a text

| Text | In the code |
| --- | --- |
| Plain | `tr("Save")` |
| With values | ``tr`Checked ${time}` ``, key `Checked {0}` |
| With a number | `trn(n, "{0} day", "{0} days", n)`, key `{0} days` with one text per form |
| With a link or another element inside | ``trParts`See ${link}.` `` as content for `h()`, key `See {0}.` |

Then add the key to each file in `web/languages/`. `node --test tests/web/*.test.cjs` names every text that has no translation or misses its function, and every translation that is no longer used.

- Write whole sentences. Don't build one from parts with `+` or from a word inside `${}`, because other languages have another word order. `listText(names)` joins names with commas and “and”, and `midSentence(label)` puts a label inside an English sentence in lower case.
- Never compare a translated text or use it as a key. Use a state or an error code.
- Names, notes and everything else that people or suppliers wrote stay as they are.

## Add a language

1. Copy `web/languages/de.js`, name it after the two-letter code of the language, and translate the texts. The number forms are those of [`Intl.PluralRules`](https://developer.mozilla.org/docs/Web/JavaScript/Reference/Global_Objects/Intl/PluralRules), for example `one`, `few` and `other`.
2. Load the file in `web/index.html`, serve it in `src/web.rs`, and add it to `tests/web/language.cjs`.
3. Add the language with its own name to `LANGUAGES` in `web/language.js`.

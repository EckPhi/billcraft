# Translating BillCraft

The web interface is written in English. The English text in `web/app.js` and `web/guide.js` is the key of its translation in `web/languages/<code>.js`. A text without a translation appears in English.

People choose their language under **Your account**, **Settings** or on the sign-in page. BillCraft saves it with their sign-in, so that it applies on their other devices too. Without a sign-in, the browser remembers it. Until someone chooses a language, BillCraft follows the browser, and is English if it does not have the browser's language.

German covers the web interface and the messages that the server sends to it. Emails and messages to a service have the language chosen under **Settings → Notifications**, for each organization. The bar of the desktop app and the Mac menu follow the system. Plugins bring their own translations, see [Package metadata](../PLUGINS.md#translations). The JSON for webhooks, logs on the server, the command line and messages for plugin authors are English.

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

## Messages from the server

The server writes its messages in English, for the web interface as well as for the API and the command line. `web/languages/messages.<code>.js` has their translations. The key is the English text in `src/`, with `{0}`, `{1}` and so on for the values of `format!`. In the translation, `{+0}` stands for a value that is a message itself, such as the cause of a failure, and `{#0}` for a whole number. Names and other values stay as they are.

`serverText(message)` finds the entry by comparing the message with the keys. It also translates a message inside of another one, and several messages in a row. `api()` does this for errors. Use `serverText` wherever the page shows another message from the server, such as a reason or a problem, and compare only the message itself, not the result.

When you add a message that people see in the web interface, add its translation too. When you change one, change its key. `src/language.rs` uses the same file and the same rules for notifications.

The tests find keys that no longer exist, but not messages without a translation.

## Plugins and the desktop app

`pluginText(text, definition)` shows a label, hint or description of a plugin. It looks in the `translations` of this definition, then in `messages.<code>.js`, which has the texts of the included plugins from `exporters/` and `ocr-plugins/`. `serverText` also knows the translations of the installed plugins, for the messages of their modules, but a plugin cannot change a message of BillCraft.

The bar of the desktop app has its own short list in `web/desktop.html`, because the page cannot load files. Its messages come from `messages.<code>.js`.

## Add a language

1. Copy `web/languages/de.js` and `web/languages/messages.de.js`, name them after the two-letter code of the language, and translate the texts. The number forms are those of [`Intl.PluralRules`](https://developer.mozilla.org/docs/Web/JavaScript/Reference/Global_Objects/Intl/PluralRules), for example `one`, `few` and `other`.
2. Load the files in `web/index.html`, serve them in `src/web.rs`, and add them to `tests/web/language.cjs`.
3. Add the language with its own name to `LANGUAGES` in `web/language.js`, and its code to `src/language.rs`.
4. Add its texts to `TEXTS` in `web/desktop.html` and to the menu in `src/desktop.rs`.

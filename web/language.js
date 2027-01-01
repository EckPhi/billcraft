"use strict";
// The language of the web interface. Texts stay in English in the code and are the keys of the
// translations in `languages/`, so a text without a translation appears in English.
// docs/translations.md explains how to add a text or a language.

const TRANSLATIONS = {};
// The same for messages from the server, which arrive with their values filled in.
const MESSAGES = {};
// What people can choose, each in its own language.
const LANGUAGES = { en: "English", de: "Deutsch" };

// The choice in this browser. Without one it is English, because texts of plugins are still in English.
const chosenLanguage = localStorage.getItem("billcraft-language")?.match(/^[a-z]{2}$/)?.[0];
const language = chosenLanguage || "en";
// Dates, numbers and amounts: the chosen language, in the form used in the person's region.
// Without a choice, the browser decides.
const locale = (() => {
  if (!chosenLanguage) return undefined;
  const tags = navigator.languages || [];
  const own = tags.find((tag) => tag.slice(0, 2).toLowerCase() === language);
  const region = tags[0]?.match(/-([A-Z]{2})$/)?.[1];
  return own || (region ? `${language}-${region}` : language);
})();
document.documentElement.lang = language;

const translation = (key) => TRANSLATIONS[language]?.[key];
// The key of a template: `Checked ${time}` becomes "Checked {0}".
const textKey = (strings) => strings.reduce((key, part, i) => `${key}{${i - 1}}${part}`);
const fillText = (text, values) => text.replace(/\{(\d+)\}/g, (_, i) => values[i] ?? "");

/** The text in the chosen language: tr("Save") or tr`Checked ${time}`. */
function tr(text, ...values) {
  const key = Array.isArray(text) ? textKey(text) : text;
  return values.length ? fillText(translation(key) ?? key, values) : translation(key) ?? key;
}
/** A text that depends on a number: trn(n, "{0} invoice added", "{0} invoices added", n). */
function trn(count, one, other, ...values) {
  const forms = translation(other);
  const form = forms ? forms[new Intl.PluralRules(language).select(Number(count))] ?? forms.other : Number(count) === 1 ? one : other;
  return fillText(form, values);
}
/** A sentence with elements in it, such as links, as children for h(): trParts`See ${link}.` */
function trParts(strings, ...values) {
  const key = textKey(strings);
  return (translation(key) ?? key).split(/\{(\d+)\}/).map((part, i) => i % 2 ? values[part] : part);
}
// Texts with values, as patterns. The one with the most words of its own comes first.
let messagePatterns;
// A value must not take another message with it. At the start it ends before the next sentence.
const fits = (value, leads, kind) => !(leads ? /\. |: |; |\n/ : kind ? /$^/ : /; |\n/).test(value);
const patternsOf = (texts) => Object.keys(texts).filter((key) => key.includes("{0}")).map((key) => {
  const parts = key.split(/\{(\d+)\}/);
  const order = parts.filter((_, i) => i % 2);
  const kinds = order.map((at) => texts[key].match(`\\{([+#]?)${at}\\}`)[1]);
  const pattern = parts.map((part, i) => i % 2
    ? kinds[(i - 1) / 2] === "#" ? "(\\d+)" : "([^]+?)"
    : part.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")).join("");
  return {
    key, order, kinds,
    leads: !parts[0],
    size: parts.filter((_, i) => i % 2 === 0).join("").length,
    pattern: new RegExp(`^${pattern}$`),
  };
}).sort((a, b) => b.size - a.size);
/** The server writes dates as 2026-01-31. */
const localDate = (value) => value.replace(/^\d{4}-\d\d-\d\d(?=$|\. )/, (text) => {
  const date = new Date(`${text}T00:00`);
  return isNaN(date) ? text : date.toLocaleDateString(locale, { year: "numeric", month: "2-digit", day: "2-digit" });
});
function singleMessage(texts, message) {
  if (Object.hasOwn(texts, message)) return texts[message];
  // Some callers leave out the full stop, and others add one.
  const stop = message.endsWith(".");
  const other = stop ? message.slice(0, -1) : `${message}.`;
  if (Object.hasOwn(texts, other)) return stop ? `${texts[other]}.` : texts[other].replace(/\.$/, "");
  messagePatterns ??= patternsOf(texts);
  for (const { key, order, kinds, leads, pattern } of messagePatterns) {
    const found = message.match(pattern);
    if (!found || !kinds.every((kind, i) => fits(found[i + 1], leads && i === 0, kind))) continue;
    const values = [];
    order.forEach((at, i) => { values[at] = found[i + 1]; });
    return texts[key].replace(/\{([+#]?)(\d+)\}/g, (_, kind, at) => localDate(kind === "+" ? serverText(values[at]) : values[at]));
  }
  return undefined;
}
// The most parts that one message has, when it is inside of a longer one.
const MESSAGE_PARTS = 6;
/**
 * A message from the server in the chosen language. What has no translation stays as it is, such as
 * the answer of another server inside of a message. Never compare the result with a text.
 */
function serverText(message) {
  const texts = MESSAGES[language];
  if (!texts || typeof message !== "string" || !message || message.length > 10_000) return message;
  const whole = singleMessage(texts, message);
  if (whole !== undefined) return whole;
  // Several messages in one, such as a name, a failure and its cause. Separators have odd places.
  const parts = message.split(/(\n|\. |; |: )/);
  let result = "";
  for (let at = 0; at < parts.length;) {
    let found, end = Math.min(parts.length, at + 2 * MESSAGE_PARTS - 1);
    for (; end > at; end -= 2) {
      found = (at || end < parts.length) && parts[at] ? singleMessage(texts, parts.slice(at, end).join("")) : undefined;
      if (found !== undefined) break;
    }
    if (found === undefined) end = at + 1;
    result += (found ?? parts[at]) + (parts[end] ?? "");
    at = end + 1;
  }
  return result;
}
/** A label inside of a sentence. English writes it small, and German keeps its nouns large. */
const midSentence = (label) => language === "en" ? label.toLowerCase() : label;
/** Names as a list in a sentence: "a and b". */
const listText = (names) => new Intl.ListFormat(language).format(names);

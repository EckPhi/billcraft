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
// A value at the start ends before the next sentence, so that it takes no other message with it.
const LEADING_VALUE = "((?:(?!\\. |: |\\n)[^])+?)";
const patternsOf = (texts) => Object.keys(texts).filter((key) => key.includes("{0}"))
  .map((key) => ({ key, parts: key.split(/\{(\d+)\}/) }))
  .map(({ key, parts }) => ({
    key,
    order: parts.filter((_, i) => i % 2),
    size: parts.filter((_, i) => i % 2 === 0).join("").length,
    pattern: new RegExp(`^${parts.map((part, i) => i % 2 ? (i === 1 && !parts[0] ? LEADING_VALUE : "([^]+?)") : part.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")).join("")}$`),
  })).sort((a, b) => b.size - a.size);
/**
 * A message from the server in the chosen language. What has no translation stays as it is, such as
 * the answer of another server inside of a message. Never compare the result with a text.
 */
function serverText(message) {
  const texts = MESSAGES[language];
  if (!texts || typeof message !== "string" || !message || message.length > 10_000) return message;
  if (Object.hasOwn(texts, message)) return texts[message];
  // Some callers leave out the full stop, and others add one.
  const stop = message.endsWith(".");
  const other = stop ? message.slice(0, -1) : `${message}.`;
  if (Object.hasOwn(texts, other)) return stop ? `${texts[other]}.` : texts[other].replace(/\.$/, "");
  messagePatterns ??= patternsOf(texts);
  for (const { key, order, pattern } of messagePatterns) {
    const found = message.match(pattern);
    if (!found) continue;
    const values = [];
    order.forEach((at, i) => { values[at] = found[i + 1]; });
    return texts[key].replace(/\{(\+?)(\d+)\}/g, (_, message, at) => message ? serverText(values[at]) : values[at]);
  }
  // Several messages in one, such as a failure and its cause.
  const separator = ["\n", ". ", "; ", ": "].find((found) => message.indexOf(found) > 0);
  return separator ? message.split(separator).map(serverText).join(separator) : message;
}
/** A label inside of a sentence. English writes it small, and German keeps its nouns large. */
const midSentence = (label) => language === "en" ? label.toLowerCase() : label;
/** Names as a list in a sentence: "a and b". */
const listText = (names) => new Intl.ListFormat(language).format(names);

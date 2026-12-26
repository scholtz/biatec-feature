import { h, shallowRef } from 'vue';
import type { FunctionalComponent } from 'vue';
import en from './locales/en.json';

export type MessageKey = keyof typeof en;
/** Text, or one text for each plural category of the language. */
type Message = string | Partial<Record<Intl.LDMLPluralRule, string>>;
type Catalog = Record<string, Message>;
type Parameters = Record<string, string | number>;

/** In their own language, so that everybody finds theirs. */
export const languages = {
  en: 'English',
  ar: 'العربية',
  cs: 'Čeština',
  de: 'Deutsch',
  es: 'Español',
  fr: 'Français',
  hi: 'हिन्दी',
  id: 'Bahasa Indonesia',
  it: 'Italiano',
  ja: '日本語',
  ko: '한국어',
  pl: 'Polski',
  pt: 'Português',
  ru: 'Русский',
  sk: 'Slovenčina',
  tr: 'Türkçe',
  zh: '简体中文',
} as const;
export type Language = keyof typeof languages;

const loaders = import.meta.glob<Catalog>(['./locales/*.json', '!./locales/en.json'], { import: 'default' });
const storageKey = 'biatec-language';

export const language = shallowRef<Language>('en');
const catalog = shallowRef<Catalog>(en);

const supported = (tag: string | null | undefined): Language | undefined => {
  const code = tag?.toLowerCase().split('-')[0] ?? '';
  return code in languages ? (code as Language) : undefined;
};

let latest: Language = 'en';

/** False when another language was chosen while the file of this one was loading. */
export async function setLanguage(code: Language): Promise<boolean> {
  latest = code;
  let loaded: Catalog;
  try {
    loaded = code === 'en' ? en : await loaders[`./locales/${code}.json`]();
  } catch {
    if (latest !== code) return false;
    throw new Error(t('error.language'));
  }
  if (latest !== code) return false;
  catalog.value = loaded;
  language.value = code;
  document.documentElement.lang = code;
  document.documentElement.dir = code === 'ar' ? 'rtl' : 'ltr';
  return true;
}

/** The browser throws when it blocks the storage; then the choice lasts until the page is closed. */
function stored(): string | null {
  try {
    return localStorage.getItem(storageKey);
  } catch {
    return null;
  }
}

/** The language that the user chose, or the first known one of the browser. */
export async function startLanguage() {
  const wanted = supported(stored()) ?? navigator.languages.map(supported).find(Boolean) ?? 'en';
  // English is always there, also when the file cannot be loaded.
  await setLanguage(wanted).catch(() => setLanguage('en'));
}

export async function chooseLanguage(code: Language) {
  if (!(await setLanguage(code))) return;
  try {
    localStorage.setItem(storageKey, code);
  } catch {
    // See `stored`.
  }
}

/** British date order, as an international default for English. */
const dates = () => (language.value === 'en' ? 'en-GB' : language.value);

export const number = (value: number, options?: Intl.NumberFormatOptions) => value.toLocaleString(language.value, options);
export const time = (iso: string | null) =>
  iso ? new Date(iso).toLocaleString(dates(), { dateStyle: 'medium', timeStyle: 'short' }) : '–';
/** A calendar day such as 2026-12-31, which has no time zone. */
export const day = (iso: string) => new Date(iso).toLocaleDateString(dates(), { dateStyle: 'medium', timeZone: 'UTC' });

function pattern(key: MessageKey, count?: number): string {
  const message = catalog.value[key] ?? (en as Catalog)[key];
  // A newer server can send values without a text, such as `operator.new_one`.
  if (message === undefined) return key.slice(key.indexOf('.') + 1);
  if (typeof message === 'string') return message;
  const category = new Intl.PluralRules(language.value).select(count ?? 0);
  return message[category] ?? message.other ?? '';
}

export const isMessage = (key: string): key is MessageKey => key in en;

/** What happened. Actions of a newer server are shown as they are. */
export function actionLabel(action: string) {
  const key = `action.${action}`;
  return isMessage(key) ? t(key) : action;
}

/** `count` also selects the plural form. */
export function t(key: MessageKey, parameters: Parameters = {}): string {
  return pattern(key, parameters.count as number | undefined).replace(/\{(\w+)\}/g, (_, name: string) => {
    const value = parameters[name];
    return typeof value === 'number' ? number(value) : (value ?? '');
  });
}

/** A message with elements in it: `<Rich message="…"><template #name>…</template></Rich>`. */
export const Rich: FunctionalComponent<{ message: MessageKey }> = (props, { slots }) =>
  h('span', pattern(props.message).split(/\{(\w+)\}/).map((part, i) => (i % 2 ? slots[part]?.() : part)));
Rich.props = ['message'];

export function parseJson(text: string) {
  try {
    return JSON.parse(text);
  } catch {
    // The browser explains the problem only in English.
    throw new Error(t('error.json'));
  }
}

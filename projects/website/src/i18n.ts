import { inject } from 'vue';
import type { InjectionKey } from 'vue';

type English = typeof import('./locales/en.json');
export type TextKey = { [K in keyof English]: English[K] extends string ? K : never }[keyof English];
export type ArticleKey = Exclude<keyof English, TextKey | 'default'>;
export type Catalog = Record<string, string | string[]>;

/** English has no prefix in the address. The others are at `/<code>/`. */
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
export const codes = Object.keys(languages) as Language[];
export const direction = (language: Language) => (language === 'ar' ? 'rtl' : 'ltr');

/** Address of a page in a language. */
export const address = (language: Language, path: string) =>
  language === 'en' ? path : `/${language}${path === '/' ? '' : path}`;

/** The opposite of `address`. */
export function locate(pathname: string): { language: Language; path: string } {
  const clean = pathname.replace(/(\.html|\/index\.html|\/)$/, '');
  const [, first] = clean.split('/');
  const language = first !== 'en' && first in languages ? (first as Language) : 'en';
  return { language, path: (language === 'en' ? clean : clean.slice(first.length + 1)) || '/' };
}

export function createSite(language: Language, catalog: Catalog) {
  return {
    language,
    t: (key: TextKey) => catalog[key] as string,
    article: (key: ArticleKey) => catalog[key] as string[],
    link: (path: string) => address(language, path),
    number: (value: number, options?: Intl.NumberFormatOptions) => value.toLocaleString(language, options),
  };
}
export const siteKey: InjectionKey<ReturnType<typeof createSite>> = Symbol('site');
export const useSite = () => inject(siteKey)!;

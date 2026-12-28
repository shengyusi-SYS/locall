import i18n from 'i18next';
import LanguageDetector from 'i18next-browser-languagedetector';
import { initReactI18next } from 'react-i18next';
import enShared from '../../locales/messages/en.json';
import zhShared from '../../locales/messages/zh-CN.json';
import enWeb from './locales/en.json';
import zhWeb from './locales/zh-CN.json';

const en = { ...enWeb, stations: enShared.stations, monitor: { ...enWeb.monitor, ...enShared.monitor } };
const zh = { ...zhWeb, stations: zhShared.stations, monitor: { ...zhWeb.monitor, ...zhShared.monitor } };

declare module 'i18next' {
  interface CustomTypeOptions {
    resources: { translation: typeof en; messages: typeof zhShared.messages; sunshine: typeof enShared.sunshine };
  }
}

export const languages = { en: 'English', 'zh-CN': '简体中文' } as const;
export type LanguagePreference = keyof typeof languages | 'auto';
const storageKey = 'locall.language';

function savedLanguage(): LanguagePreference {
  try {
    const value = localStorage.getItem(storageKey);
    if (value === 'en' || value === 'zh-CN') return value;
  } catch { /* This browser does not persist site data. */ }
  return 'auto';
}

export let preference = savedLanguage();
i18n.use(LanguageDetector).use(initReactI18next);
void i18n.init({
  resources: { en: { translation: en, ...enShared }, 'zh-CN': { translation: zh, ...zhShared } },
  lng: preference === 'auto' ? undefined : preference,
  supportedLngs: Object.keys(languages),
  fallbackLng: 'en',
  detection: {
    order: ['navigator'], caches: [],
    convertDetectedLanguage: (tag) => /^zh(?:-|$)/i.test(tag) ? 'zh-CN' : tag,
  },
  interpolation: { escapeValue: false },
  initAsync: false,
});

export function setLanguage(value: LanguagePreference) {
  preference = value;
  try {
    if (value === 'auto') localStorage.removeItem(storageKey);
    else localStorage.setItem(storageKey, value);
  } catch { /* Apply the choice for this session. */ }
  void i18n.changeLanguage(value === 'auto' ? undefined : value);
}

export const t = i18n.t;

// Translate only the fixed part of a known API message. Details may contain
// service names, addresses or errors reported by the operating system.
export function messageText(message: string, fallback = message): string {
  const [id] = message.split(': ', 1);
  if (!Object.hasOwn(zhShared.messages, id)) return fallback;
  return (i18n.getResource(i18n.resolvedLanguage!, 'messages', id, { keySeparator: false }) ?? id) + message.slice(id.length);
}

export function tcpAdvice(code?: string): string | undefined {
  if (code && Object.hasOwn(enShared.tcpAdvice, code)) {
    return i18n.getResource(i18n.resolvedLanguage!, 'tcpAdvice', code, { keySeparator: false });
  }
}

export function channelName(adapter: string | null | undefined, name: string | null | undefined): string | null | undefined {
  if (adapter !== 'sunshine' || !name || !Object.hasOwn(enShared.sunshine, name)) return name;
  return i18n.getResource(i18n.resolvedLanguage!, 'sunshine', name) ?? name;
}

if (typeof document !== 'undefined' && document.documentElement) {
  const update = () => {
    document.documentElement.lang = i18n.resolvedLanguage ?? 'en';
    document.querySelector('meta[name="description"]')?.setAttribute('content', t('nav.description'));
  };
  update();
  i18n.on('languageChanged', update);
  window.addEventListener('languagechange', () => {
    if (preference === 'auto') void i18n.changeLanguage();
  });
}

function localeFormats(language = 'en') {
  const locale = globalThis.navigator?.languages?.find((tag) => tag.split('-')[0] === language.split('-')[0])
    ?? language;
  const and = new Intl.ListFormat(locale, { type: 'conjunction' });
  return {
    metric: new Intl.NumberFormat(locale, { maximumFractionDigits: 1 }).format,
    count: new Intl.NumberFormat(locale).format,
    time: new Intl.DateTimeFormat(locale, { timeStyle: 'medium' }).format,
    shortTime: new Intl.DateTimeFormat(locale, { timeStyle: 'short' }).format,
    dateTime: new Intl.DateTimeFormat(locale, { dateStyle: 'medium', timeStyle: 'short' }).format,
    access: new Intl.DateTimeFormat(locale, { month: 'numeric', day: 'numeric', hour: '2-digit', minute: '2-digit' }).format,
    and: and.format.bind(and),
  };
}

export let formats = localeFormats(i18n.resolvedLanguage);
i18n.on('languageChanged', () => { formats = localeFormats(i18n.resolvedLanguage); });

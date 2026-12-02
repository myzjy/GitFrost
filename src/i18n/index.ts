import { useSyncExternalStore } from "react";

import enUS from "./locales/en-US.json";
import zhCN from "./locales/zh-CN.json";

/**
 * Minimal i18n core.
 *
 * Design constraints:
 * - Zero runtime dependency: a JSON catalogue plus a 3-line interpolation is
 *   enough for a desktop shell, and it keeps the bundle small.
 * - Flat dotted keys ("repo.staged") instead of nested objects: `keyof` stays a
 *   flat union, so every `t()` call is checked at compile time.
 * - The zh-CN catalogue is the source of truth for the key set. en-US is forced
 *   to match it through `satisfies`, so a forgotten translation breaks the build
 *   instead of silently shipping an untranslated string.
 */

export type LocaleCode = "zh-CN" | "en-US";

/** Every message key is defined by the zh-CN catalogue. */
export type MessageKey = keyof typeof zhCN;

/** Compile-time guard: a missing en-US key is a type error. */
export const EN_US_CATALOGUE = enUS satisfies Record<MessageKey, string>;

/** Ordered list used by the locale switcher in the UI. */
export const LOCALES: ReadonlyArray<LocaleCode> = ["zh-CN", "en-US"];

const CATALOGUES: Record<LocaleCode, Record<string, string>> = {
  "zh-CN": zhCN,
  "en-US": enUS,
};

const FALLBACK_LOCALE: LocaleCode = "en-US";
const STORAGE_KEY = "gitfrost.locale";
const PLACEHOLDER = /\{(\w+)\}/g;

function isLocaleCode(value: unknown): value is LocaleCode {
  return value === "zh-CN" || value === "en-US";
}

function detectLocale(): LocaleCode {
  try {
    const saved = localStorage.getItem(STORAGE_KEY);
    if (isLocaleCode(saved)) return saved;
  } catch {
    /* localStorage is unavailable in private mode and some sandboxed shells */
  }
  const preferred = typeof navigator === "undefined" ? "" : navigator.language;
  return preferred.toLowerCase().startsWith("zh") ? "zh-CN" : FALLBACK_LOCALE;
}

let activeLocale: LocaleCode = detectLocale();
const subscribers = new Set<() => void>();

function syncDocumentLang(): void {
  if (typeof document !== "undefined") {
    document.documentElement.lang = activeLocale;
  }
}

syncDocumentLang();

export function getLocale(): LocaleCode {
  return activeLocale;
}

export function setLocale(next: LocaleCode): void {
  if (next === activeLocale) return;
  activeLocale = next;
  try {
    localStorage.setItem(STORAGE_KEY, next);
  } catch {
    /* persistence is best effort; the choice still applies to this session */
  }
  syncDocumentLang();
  for (const notify of subscribers) notify();
}

function subscribe(notify: () => void): () => void {
  subscribers.add(notify);
  return () => {
    subscribers.delete(notify);
  };
}

/**
 * Subscribes the calling component to locale changes.
 * Components that render translated text must call this, otherwise `t()` keeps
 * returning the previous language after a switch.
 */
export function useLocale(): LocaleCode {
  return useSyncExternalStore(subscribe, getLocale, getLocale);
}

function interpolate(
  template: string,
  params: Record<string, string | number>,
): string {
  return template.replace(PLACEHOLDER, (match, name: string) =>
    name in params ? String(params[name]) : match,
  );
}

/**
 * Resolves a message key.
 * Falls back to en-US, then to the raw key, so a missing translation never
 * throws inside render.
 */
export function t(
  key: MessageKey,
  params?: Record<string, string | number>,
): string {
  const active = CATALOGUES[activeLocale] ?? CATALOGUES[FALLBACK_LOCALE];
  const template = active[key] ?? CATALOGUES[FALLBACK_LOCALE][key];
  if (template === undefined) {
    if (import.meta.env.DEV) console.warn(`[i18n] missing message: ${key}`);
    return key;
  }
  return params ? interpolate(template, params) : template;
}

/** Resolves a runtime-built key (for example `errors.${code}.message`). */
export function tDynamic(
  key: string,
  params?: Record<string, string | number>,
): string | null {
  if (hasMessage(key)) return t(key, params);
  if (import.meta.env.DEV) console.warn(`[i18n] missing message: ${key}`);
  return null;
}

/** True when the active catalogue or the en-US fallback defines the key. */
export function hasMessage(key: string): key is MessageKey {
  const active = CATALOGUES[activeLocale] ?? CATALOGUES[FALLBACK_LOCALE];
  return (
    active[key] !== undefined ||
    CATALOGUES[FALLBACK_LOCALE][key] !== undefined
  );
}

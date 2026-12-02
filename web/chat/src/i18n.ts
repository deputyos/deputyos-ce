// SPDX-License-Identifier: Apache-2.0
// Translations: one catalog per language in locales/<code>.json. English ships
// in the bundle and is the fallback; another language loads when chosen.
// Language comes from ?lang=, else the browser's languages.
// Plurals use vue-i18n's pipe form: "no files | one file | {n} files".
import { createI18n } from "vue-i18n";
import en from "./locales/en.json";

export interface LocaleInfo {
  code: string;
  dir: "ltr" | "rtl";
}

export const LOCALES: LocaleInfo[] = [
  "en", "es", "fr", "de", "pt-BR", "it", "zh-CN", "ja", "ko", "hi", "ar", "ru", "tr", "id",
].map((code) => ({ code, dir: code === "ar" ? "rtl" : "ltr" }));

const others = import.meta.glob(["./locales/*.json", "!./locales/en.json"]);

export const i18n = createI18n({
  legacy: false,
  locale: "en",
  fallbackLocale: "en",
  messages: { en },
  missingWarn: false,
  fallbackWarn: false,
});

/** Translate outside components. */
export const t = i18n.global.t;

function match(wanted: string): string | undefined {
  const lower = wanted.toLowerCase();
  const exact = LOCALES.find((l) => l.code.toLowerCase() === lower);
  if (exact) return exact.code;
  // "zh-TW" has no catalog; any other Chinese, Portuguese… takes the one we have.
  return LOCALES.find((l) => l.code.split("-")[0].toLowerCase() === lower.split("-")[0])?.code;
}

export function preferredLocale(): string {
  const asked = new URLSearchParams(location.search).get("lang");
  if (asked) {
    const found = match(asked);
    if (found) return found;
  }
  for (const wanted of navigator.languages ?? [navigator.language]) {
    const found = match(wanted);
    if (found) return found;
  }
  return "en";
}

export async function setLocale(code: string) {
  const info = LOCALES.find((l) => l.code === code) ?? LOCALES[0];
  if (info.code !== "en" && !(i18n.global.availableLocales as string[]).includes(info.code)) {
    const load = others[`./locales/${info.code}.json`];
    if (load) {
      const module = (await load()) as { default: typeof en };
      i18n.global.setLocaleMessage(info.code as "en", module.default);
    }
  }
  (i18n.global.locale as unknown as { value: string }).value = info.code;
  document.documentElement.lang = info.code;
  document.documentElement.dir = info.dir;
}

/** The current language, for Intl formatting. */
export function currentLocale(): string {
  return (i18n.global.locale as unknown as { value: string }).value;
}

import { LOCALES, setLocale, t, useLocale, type MessageKey } from "../i18n";
import type { LocaleCode } from "../i18n";

/** Short labels stay in the catalogue so the switcher itself is translatable. */
const LABEL_KEYS: Record<LocaleCode, MessageKey> = {
  "zh-CN": "locale.zhCN",
  "en-US": "locale.enUS",
};

/**
 * Locale switcher rendered in the header.
 * A segmented control instead of a dropdown: with two locales, one click beats
 * opening a menu.
 */
export default function LocaleSwitch() {
  const active = useLocale();

  return (
    <div className="locale-switch" role="group" aria-label={t("locale.switch")}>
      {LOCALES.map((code) => (
        <button
          key={code}
          type="button"
          className={`locale-option${code === active ? " is-active" : ""}`}
          aria-pressed={code === active}
          title={t("locale.switch")}
          onClick={() => setLocale(code)}
        >
          {t(LABEL_KEYS[code])}
        </button>
      ))}
    </div>
  );
}

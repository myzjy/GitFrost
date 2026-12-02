import { t } from "../i18n";

/**
 * Relative timestamp for a commit or a branch tip.
 * Delegates to Intl.RelativeTimeFormat so plural rules and word order stay
 * correct in every locale instead of hand-built "N minutes ago" strings.
 */
export function formatRelative(seconds: number, locale: string): string {
  const diff = Math.round(Date.now() / 1000 - seconds);
  const abs = Math.abs(diff);
  if (abs < 60) return t("time.justNow");

  const formatter = new Intl.RelativeTimeFormat(locale, { numeric: "auto" });
  if (abs < 3600) return formatter.format(-Math.floor(abs / 60), "minute");
  if (abs < 86400) return formatter.format(-Math.floor(abs / 3600), "hour");
  if (abs < 86400 * 30) return formatter.format(-Math.floor(abs / 86400), "day");
  return new Date(seconds * 1000).toLocaleDateString(locale);
}

/** Absolute timestamp, used as a tooltip where the relative form is ambiguous. */
export function formatAbsolute(seconds: number, locale: string): string {
  return new Date(seconds * 1000).toLocaleString(locale);
}

import { locale } from "./i18n";
import type { Language } from "./types";

export function localDateFormatter(options: Intl.DateTimeFormatOptions) {
  const formatters: Partial<Record<Language, Intl.DateTimeFormat>> = {};

  return (date: Date, language: Language) => {
    // Read local time on each call so a system time zone change is reflected
    // immediately. The reusable UTC formatter only applies locale rules.
    const wallTime = new Date(0);
    wallTime.setUTCFullYear(
      date.getFullYear(),
      date.getMonth(),
      date.getDate(),
    );
    wallTime.setUTCHours(
      date.getHours(),
      date.getMinutes(),
      date.getSeconds(),
      date.getMilliseconds(),
    );
    if (!Number.isFinite(wallTime.getTime())) {
      // Preserve Intl's behavior for dates at or beyond the Date range limit.
      return new Intl.DateTimeFormat(locale(language), options).format(date);
    }

    const formatter = (formatters[language] ??= new Intl.DateTimeFormat(
      locale(language),
      { ...options, timeZone: "UTC" },
    ));
    return formatter.format(wallTime);
  };
}

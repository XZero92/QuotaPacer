import { describe, expect, it, vi } from "vitest";
import { localDateFormatter } from "./dateFormatting";
import { locale } from "./i18n";

describe("local date formatting", () => {
  const options = {
    weekday: "short",
    month: "short",
    day: "numeric",
    hour: "numeric",
    minute: "2-digit",
  } satisfies Intl.DateTimeFormatOptions;

  it.each(["ko", "en"] as const)(
    "preserves local calendar and clock labels in %s",
    (language) => {
      const format = localDateFormatter(options);
      const directFormat = new Intl.DateTimeFormat(locale(language), options);
      const dates = [
        new Date(2026, 11, 31, 23, 59),
        new Date(2027, 0, 1, 0, 1),
        new Date("2026-03-08T06:59:00Z"),
        new Date("2026-03-08T07:01:00Z"),
        new Date("2026-11-01T05:59:00Z"),
        new Date("2026-11-01T06:01:00Z"),
      ];

      expect(dates.map((date) => format(date, language))).toEqual(
        dates.map((date) => directFormat.format(date)),
      );
    },
  );

  it("constructs one formatter per language as dates and languages change", () => {
    const DateTimeFormat = Intl.DateTimeFormat;
    const constructor = vi
      .spyOn(Intl, "DateTimeFormat")
      .mockImplementation(function (locales, options) {
        return new DateTimeFormat(locales, options);
      });
    try {
      const format = localDateFormatter(options);
      const before = new Date(2026, 11, 31, 23, 59);
      const after = new Date(2027, 0, 1, 0, 1);
      const beforeKorean = format(before, "ko");
      const beforeEnglish = format(before, "en");

      expect(format(after, "ko")).not.toBe(beforeKorean);
      expect(format(after, "en")).not.toBe(beforeEnglish);
      expect(format(before, "ko")).toBe(beforeKorean);
      expect(format(before, "en")).toBe(beforeEnglish);
      expect(constructor).toHaveBeenCalledTimes(2);
    } finally {
      constructor.mockRestore();
    }
  });

  it("preserves the RangeError for an invalid date", () => {
    const format = localDateFormatter(options);
    expect(() => format(new Date(NaN), "en")).toThrow(RangeError);
  });
});

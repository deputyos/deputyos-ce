// SPDX-License-Identifier: Apache-2.0
import { currentLocale } from "../i18n";

export function formatSize(bytes: number): string {
  const units = ["byte", "kilobyte", "megabyte", "gigabyte"] as const;
  let value = bytes;
  let unit = 0;
  while (value >= 1000 && unit < units.length - 1) {
    value /= 1000;
    unit += 1;
  }
  return new Intl.NumberFormat(currentLocale(), {
    style: "unit",
    unit: units[unit],
    unitDisplay: unit === 0 ? "long" : "short",
    maximumFractionDigits: unit === 0 || value >= 100 ? 0 : 1,
  }).format(value);
}

export function formatTime(iso: string): string {
  const date = new Date(iso);
  const sameDay = new Date().toDateString() === date.toDateString();
  return new Intl.DateTimeFormat(currentLocale(), sameDay ? { timeStyle: "short" } : { dateStyle: "medium", timeStyle: "short" }).format(date);
}

export function formatFull(iso: string): string {
  return new Intl.DateTimeFormat(currentLocale(), { dateStyle: "full", timeStyle: "short" }).format(new Date(iso));
}

export type Age = "today" | "yesterday" | "week" | "older";

export function age(iso: string, now = new Date()): Age {
  const start = new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime();
  const then = new Date(iso).getTime();
  if (then >= start) return "today";
  if (then >= start - 86_400_000) return "yesterday";
  if (then >= start - 7 * 86_400_000) return "week";
  return "older";
}

export function formatNumber(n: number): string {
  return new Intl.NumberFormat(currentLocale()).format(n);
}

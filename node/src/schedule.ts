// When a cron job runs, as typed values instead of a string. Always UTC.
//
//   app.cron("cleanup", daily(at(3)), cleanup);                        // every day at 03:00
//   app.cron("digest", weekly(at(9), Weekday.Mon, Weekday.Fri), d);    // Monday and Friday at 09:00
//   app.cron("refresh", every(6), refresh);                            // every 6 hours
//
// A time of day comes from `at(hour, minute)`, days are `Weekday` and `Month` values. A schedule that
// cannot exist throws where it is written, before the service starts. graft-engine also refuses anything
// that would run more than once an hour.

export const Weekday = { Sun: 0, Mon: 1, Tue: 2, Wed: 3, Thu: 4, Fri: 5, Sat: 6 } as const;
export type Weekday = (typeof Weekday)[keyof typeof Weekday];

export const Month = { Jan: 1, Feb: 2, Mar: 3, Apr: 4, May: 5, Jun: 6, Jul: 7, Aug: 8, Sep: 9, Oct: 10, Nov: 11, Dec: 12 } as const;
export type Month = (typeof Month)[keyof typeof Month];

const LONGEST: Record<number, number> = { 1: 31, 2: 29, 3: 31, 4: 30, 5: 31, 6: 30, 7: 31, 8: 31, 9: 30, 10: 31, 11: 30, 12: 31 };
const MONTH_NAME = Object.fromEntries(Object.entries(Month).map(([name, n]) => [n, name]));

/** A cron schedule as 5 fields. Build one with the functions below; pass it to `App.cron`. */
export class Schedule {
  readonly expr: string;
  constructor(expr: string) {
    this.expr = expr;
  }
  toString(): string {
    return this.expr;
  }
  equals(other: Schedule): boolean {
    return other instanceof Schedule && other.expr === this.expr;
  }
}

/** A time of day in whole minutes (UTC). Make one with `at`. */
export class TimeOfDay {
  readonly hour: number;
  readonly minute: number;
  constructor(hour: number, minute: number) {
    this.hour = hour;
    this.minute = minute;
  }
}

function whole(value: number, what: string): void {
  if (!Number.isInteger(value)) throw new TypeError(`graft: ${what} must be a whole number, not ${value}`);
}

/** 03:00 is `at(3)`, 09:30 is `at(9, 30)`. */
export function at(hour: number, minute = 0): TimeOfDay {
  whole(hour, "the hour");
  whole(minute, "the minute");
  if (hour < 0 || hour > 23) throw new RangeError(`graft: the hour ${hour} must be 0 to 23`);
  if (minute < 0 || minute > 59) throw new RangeError(`graft: the minute ${minute} must be 0 to 59`);
  return new TimeOfDay(hour, minute);
}

function on(dom: string | number, month: string | number, dow: string, when: TimeOfDay): Schedule {
  if (!(when instanceof TimeOfDay)) throw new TypeError(`graft: the time of day must come from at(hour, minute), not ${String(when)}`);
  return new Schedule(`${when.minute} ${when.hour} ${dom} ${month} ${dow}`);
}

function pick<T extends number>(set: Record<string, T>, value: unknown, what: string, kind: string): T {
  if (!Object.values(set).includes(value as T)) throw new TypeError(`graft: ${what} must be a ${kind} value, not ${String(value)}`);
  return value as T;
}

/** Every `hours` hours: a whole number from 1 to 23 (every 6 hours is at 00:00, 06:00, 12:00 and 18:00). Use `daily` for once a day. */
export function every(hours: number): Schedule {
  whole(hours, `every(${hours})`);
  if (hours < 1 || hours > 23) throw new RangeError(`graft: every(${hours}) must be 1 to 23 hours (use daily for once a day)`);
  return new Schedule(hours === 1 ? "0 * * * *" : `0 */${hours} * * *`);
}

/** Every hour, `minute` past it. */
export function hourly(minute: number): Schedule {
  whole(minute, "hourly()'s minute");
  if (minute < 0 || minute > 59) throw new RangeError(`graft: hourly(${minute}): the minute must be 0 to 59`);
  return new Schedule(`${minute} * * * *`);
}

/** Every day at `when`. */
export function daily(when: TimeOfDay): Schedule {
  return on("*", "*", "*", when);
}

/** On each of the given `Weekday`s, at `when`. */
export function weekly(when: TimeOfDay, ...days: Weekday[]): Schedule {
  if (days.length === 0) throw new RangeError("graft: weekly() needs at least one Weekday");
  const nums = [...new Set(days.map((d) => pick(Weekday, d, "a weekday", "Weekday")))].sort((a, b) => a - b);
  return on("*", "*", nums.join(","), when);
}

/** Monday to Friday at `when`. */
export function weekdays(when: TimeOfDay): Schedule {
  return on("*", "*", "1-5", when);
}

/** Saturday and Sunday at `when`. */
export function weekends(when: TimeOfDay): Schedule {
  return on("*", "*", "0,6", when);
}

/** On `day` (1 to 31; a month without it is skipped) of every month, at `when`. */
export function monthly(day: number, when: TimeOfDay): Schedule {
  whole(day, "monthly()'s day");
  if (day < 1 || day > 31) throw new RangeError(`graft: monthly(${day}): the day must be 1 to 31`);
  return on(day, "*", "*", when);
}

/** Once a year, on `month` and `day`, at `when`. */
export function yearly(month: Month, day: number, when: TimeOfDay): Schedule {
  const m = pick(Month, month, "the month", "Month");
  if (!Number.isInteger(day) || day < 1 || day > LONGEST[m]) throw new RangeError(`graft: yearly: ${MONTH_NAME[m]} has no day ${day}`);
  return on(day, m, "*", when);
}

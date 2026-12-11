import { test } from "node:test";
import assert from "node:assert/strict";
import { at, every, hourly, daily, weekly, weekdays, weekends, monthly, yearly, Weekday, Month, Schedule } from "../src/index.ts";

const s = (x: Schedule) => String(x);

test("each builder gives the five cron fields of the schedule it names", () => {
  assert.equal(s(daily(at(3))), "0 3 * * *");
  assert.equal(s(daily(at(9, 30))), "30 9 * * *");
  assert.equal(s(every(1)), "0 * * * *");
  assert.equal(s(every(6)), "0 */6 * * *");
  assert.equal(s(hourly(30)), "30 * * * *");
  assert.equal(s(weekdays(at(8, 30))), "30 8 * * 1-5");
  assert.equal(s(weekends(at(10))), "0 10 * * 0,6");
  assert.equal(s(monthly(15, at(6, 30))), "30 6 15 * *");
  assert.equal(s(yearly(Month.Mar, 5, at(9))), "0 9 5 3 *");
});

test("weekly takes weekdays by name, in any order, once each", () => {
  assert.equal(s(weekly(at(9), Weekday.Fri, Weekday.Mon, Weekday.Fri)), "0 9 * * 1,5");
  assert.equal(s(weekly(at(17, 5), Weekday.Sun)), "5 17 * * 0");
});

test("a schedule that cannot exist is refused where it is written", () => {
  assert.throws(() => at(24), /hour/);
  assert.throws(() => at(3, 60), /minute/);
  assert.throws(() => at(1.5), /whole/);
  assert.throws(() => every(0), /1 to 23/);
  assert.throws(() => every(24), /1 to 23/);
  assert.throws(() => every(1.5), /whole/);
  assert.throws(() => hourly(60), /0 to 59/);
  assert.throws(() => weekly(at(9)), /at least one/);
  assert.throws(() => weekly(at(9), 7 as Weekday), /weekday/);
  assert.throws(() => monthly(32, at(1)), /1 to 31/);
  assert.throws(() => monthly(0, at(1)), /1 to 31/);
  assert.throws(() => yearly(Month.Feb, 30, at(1)), /no day 30/);
  assert.throws(() => yearly(Month.Apr, 31, at(1)), /no day 31/);
  assert.throws(() => yearly(13 as Month, 1, at(1)), /month/);
});

test("a time of day is a value of its own, not a number that could be mistaken for minutes", () => {
  assert.throws(() => daily(3 as never), /at\(/);
});

test("a schedule compares by what it says", () => {
  assert.ok(daily(at(3)).equals(daily(at(3))));
  assert.ok(!daily(at(3)).equals(daily(at(4))));
});

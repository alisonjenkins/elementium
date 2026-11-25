/**
 * The SC-005 verdict, checked against stream histories whose answer is known.
 *
 * The call test that uses it takes minutes and needs a camera, a homeserver and an SFU. If the
 * verdict cannot see a receiver asking for a keyframe every second, the test built on it
 * passes the very fault it exists to catch, so it is calibrated here first.
 */
import { describe, expect, test } from "vitest";
import { judgeFarEnd, type FarEndSample } from "./keyframe-verdict";

/** One sample a second for `seconds`, decoding 30 frames a second, PLI count from `pli(t)`. */
function history(seconds: number, pli: (t: number) => number): FarEndSample[] {
  return Array.from({ length: seconds + 1 }, (_, t) => ({
    atMs: t * 1000,
    pliCount: pli(t),
    framesDecoded: 30 * t + 1,
  }));
}

describe("judgeFarEnd", () => {
  test("a receiver asking once a second, as backlog M2 recorded, fails", () => {
    const failures = judgeFarEnd(history(60, (t) => t));
    expect(failures.length).toBeGreaterThan(0);
    expect(failures.join("\n")).toMatch(/keyframe requests/);
  });

  test("one request in the first ten seconds and none after passes", () => {
    expect(judgeFarEnd(history(120, (t) => (t >= 2 ? 1 : 0)))).toEqual([]);
  });

  test("a burst during the warm-up is not held against the stream", () => {
    expect(judgeFarEnd(history(120, (t) => Math.min(t, 8)))).toEqual([]);
  });

  test("two requests inside thirty seconds after the warm-up fail", () => {
    const failures = judgeFarEnd(history(120, (t) => (t >= 40 ? 2 : t >= 20 ? 1 : 0)));
    expect(failures.join("\n")).toMatch(/2 keyframe requests/);
  });

  test("two requests more than thirty seconds apart pass", () => {
    expect(judgeFarEnd(history(120, (t) => (t >= 70 ? 2 : t >= 20 ? 1 : 0)))).toEqual([]);
  });

  test("a stream that never decodes a frame fails", () => {
    const frozen = history(30, () => 0).map((s) => ({ ...s, framesDecoded: 0 }));
    expect(judgeFarEnd(frozen)).toEqual(["the far end never decoded a frame"]);
  });

  test("a decoded-frame count that stands still for five seconds fails", () => {
    const stuck = history(60, () => 0).map((s) =>
      s.atMs >= 20_000 ? { ...s, framesDecoded: 30 * 20 + 1 } : s,
    );
    expect(judgeFarEnd(stuck).join("\n")).toMatch(/decoded-frame count stood at/);
  });

  test("a pause shorter than five seconds is not a stall", () => {
    const pause = history(60, () => 0).map((s) =>
      s.atMs >= 20_000 && s.atMs < 23_000 ? { ...s, framesDecoded: 30 * 20 + 1 } : s,
    );
    expect(judgeFarEnd(pause)).toEqual([]);
  });
});

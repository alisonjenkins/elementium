/**
 * The share instrument, checked against signals whose skew and content are known exactly.
 * A ten-minute call that cannot see a 400 ms lag, or a second application, would pass one.
 */
import { describe, expect, test } from "vitest";
import {
  APP_A_HZ,
  APP_B_HZ,
  BEEP_HZ,
  GOERTZEL_SOURCE,
  PULSE_EVERY_MS,
  beepOnsets,
  flashOnsets,
  heard,
  judgeSync,
  onsets,
  pair,
  shareTrackIndex,
  type AudioBlock,
  type Picture,
} from "./share-sync";

const RATE = 48_000;
const BLOCK = 1024;
const goertzel = new Function(`return ${GOERTZEL_SOURCE}`)() as (
  samples: Float32Array,
  rate: number,
  hz: number,
) => number;

function sine(hz: number, amplitude: number, start: number): Float32Array {
  const out = new Float32Array(BLOCK);
  for (let i = 0; i < BLOCK; i++) out[i] = amplitude * Math.sin((2 * Math.PI * hz * (start + i)) / RATE);
  return out;
}

const mix = (...parts: Float32Array[]) => {
  const out = new Float32Array(BLOCK);
  for (const p of parts) p.forEach((v, i) => (out[i] = (out[i] ?? 0) + v));
  return out;
};

const blockOf = (samples: Float32Array, atMs: number): AudioBlock => ({
  atMs,
  a: goertzel(samples, RATE, APP_A_HZ),
  beep: goertzel(samples, RATE, BEEP_HZ),
  b: goertzel(samples, RATE, APP_B_HZ),
});

describe("the Goertzel amplitude", () => {
  test("reads the amplitude of the tone it is asked for", () => {
    expect(goertzel(sine(880, 0.3, 0), RATE, 880)).toBeCloseTo(0.3, 1);
  });

  test("does not read a tone that is not there", () => {
    const x = goertzel(sine(880, 0.3, 0), RATE, APP_B_HZ);
    expect(x).toBeLessThan(0.03);
  });

  test("does not read silence", () => {
    expect(goertzel(new Float32Array(BLOCK), RATE, 880)).toBe(0);
  });
});

/** `seconds` of audio blocks: A steady, a beep for 100 ms after each pulse, B if asked. */
function audio(seconds: number, lagMs: number, withB: boolean): AudioBlock[] {
  const out: AudioBlock[] = [];
  const blockMs = (BLOCK / RATE) * 1000;
  for (let n = 0; n * blockMs < seconds * 1000; n++) {
    const atMs = n * blockMs;
    const sincePulse = (atMs - lagMs) % PULSE_EVERY_MS;
    const beeping = atMs >= lagMs && sincePulse >= 0 && sincePulse < 100;
    const start = n * BLOCK;
    out.push(
      blockOf(
        mix(
          sine(APP_A_HZ, 0.1, start),
          beeping ? sine(BEEP_HZ, 0.3, start) : new Float32Array(BLOCK),
          withB ? sine(APP_B_HZ, 0.3, start) : new Float32Array(BLOCK),
        ),
        atMs,
      ),
    );
  }
  return out;
}

function pictures(seconds: number): Picture[] {
  const out: Picture[] = [];
  for (let atMs = 0; atMs < seconds * 1000; atMs += 100) {
    out.push({ atMs, luma: atMs % PULSE_EVERY_MS === 0 ? 1 : 0.25, width: 640 });
  }
  return out;
}

describe("sync", () => {
  test.each([0, 60, 100, 400, -300])("reads a %i ms lag of the sound behind the picture", (lag) => {
    const flashes = flashOnsets(pictures(20), 640);
    const beeps = beepOnsets(audio(20, Math.max(0, lag), false)).map((t) => t + Math.min(0, lag));
    const { offsets } = pair(flashes, beeps, PULSE_EVERY_MS / 2 - 100);
    const verdict = judgeSync(offsets, 150, 1);
    // A block is 21 ms, and the onset is the block that first holds the beep.
    expect(verdict.medianMs).toBeGreaterThan(lag - 25);
    expect(verdict.medianMs).toBeLessThan(lag + 25);
    expect(verdict.beyondLimit > 0).toBe(Math.abs(lag) > 150);
  });

  test("one flash over two pictures is one onset", () => {
    const flash = [0, 100, 200, 300].map((atMs, i) => ({ atMs, on: i === 1 || i === 2 }));
    expect(onsets(flash, 1000)).toEqual([100]);
  });

  test("a beep with no flash is left over, and a flash with no beep is unmatched", () => {
    const { offsets, unmatchedPictures, unmatchedBeeps } = pair([0, 2000], [30, 5000], 900);
    expect(offsets).toEqual([30]);
    expect(unmatchedPictures).toBe(1);
    expect(unmatchedBeeps).toBe(1);
  });

  test("pictures of another size are not the share", () => {
    expect(flashOnsets(pictures(10).map((p) => ({ ...p, width: 320 })), 640)).toEqual([]);
  });
});

describe("which applications are heard", () => {
  test("application A alone: A is there throughout, B never", () => {
    const h = heard(audio(5, 0, false));
    expect(h.aPresent).toBeGreaterThan(0.99);
    expect(h.bBlocks).toBe(0);
  });

  test("a silent block now and then is the probe's, but a long silence is a gap", () => {
    const blocks = audio(5, 0, false).map((b, i) => (i % 9 === 0 ? { ...b, a: 0 } : b));
    expect(heard(blocks).aPresent).toBe(1);
    const gap = audio(5, 0, false).map((b, i) => (i >= 40 && i < 60 ? { ...b, a: 0 } : b));
    expect(heard(gap).aPresent).toBeLessThan(0.95);
  });

  test("the whole desktop is caught: B shows", () => {
    const h = heard(audio(5, 0, true));
    expect(h.bBlocks).toBe(h.blocks);
    expect(h.bPeak).toBeGreaterThan(0.2);
  });

  test("the share track is the one with a steady 880 Hz", () => {
    const share = audio(5, 0, false);
    const other = Array.from({ length: share.length }, (_, i) => ({ atMs: i, a: i % 5 === 0 ? 0.06 : 0, beep: 0, b: 0 }));
    expect(shareTrackIndex([other, share])).toBe(1);
    expect(shareTrackIndex([other])).toBeNull();
  });
});

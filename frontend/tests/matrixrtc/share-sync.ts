/**
 * What a far end measures of an application share: which applications it hears, and how far
 * the sound lags or leads the picture (SC-006, specs/009-standalone-3d-rewrite).
 *
 * The synthetic share (`crates/elementium-app/src/call/screen.rs`) is built to be measured:
 *  - application A plays a steady 880 Hz tone, and is the only thing in the window's share;
 *  - a second application plays 1760 Hz on the same desktop, and must not be heard;
 *  - every 2 s the picture is one all-white flash, and within 20 ms of handing it to the
 *    encoder the audio carries a 100 ms 1320 Hz beep.
 *
 * The far end watches the flash and the beep arrive in the same browser page, on one clock,
 * and the difference between the two is the sync the pipeline delivered. This module is the
 * arithmetic only -- no browser, no clock -- so `share-sync.test.ts` can calibrate it against
 * signals with a known skew before a ten-minute call is trusted to use it.
 */

export const APP_A_HZ = 880;
export const BEEP_HZ = 1320;
export const APP_B_HZ = 1760;
/** The flash and its beep repeat this often, so a pulse is told from its neighbour by 2 s. */
export const PULSE_EVERY_MS = 2_000;

/** A tone counts as present in a block at this amplitude (A is sent at 0.1, B and the beep at 0.3). */
export const TONE_PRESENT = 0.03;
/** The mean brightness (0..1) above which a picture is the white flash (the field is ~0.2). */
export const FLASH_LUMA = 0.6;

/**
 * In-page amplitude of `hz` in `samples`, by the Goertzel algorithm, as source text so the
 * browser and the unit test run the very same code. A pure tone of amplitude `a` reads `a`.
 */
export const GOERTZEL_SOURCE = `(samples, rate, hz) => {
  const coeff = 2 * Math.cos((2 * Math.PI * hz) / rate);
  let s1 = 0;
  let s2 = 0;
  for (let i = 0; i < samples.length; i++) {
    const s0 = samples[i] + coeff * s1 - s2;
    s2 = s1;
    s1 = s0;
  }
  const n = Math.max(1, samples.length);
  const power = s1 * s1 + s2 * s2 - coeff * s1 * s2;
  return (2 * Math.sqrt(Math.max(0, power))) / n;
}`;

/** One 1024-sample block of one inbound audio track, in the page's `performance.now()` ms. */
export interface AudioBlock {
  atMs: number;
  /** Amplitude at 880 Hz, 1320 Hz and 1760 Hz. */
  a: number;
  beep: number;
  b: number;
}

/** One picture of one inbound video track, in the page's `performance.now()` ms. */
export interface Picture {
  atMs: number;
  /** Mean brightness, 0..1. */
  luma: number;
  width: number;
}

/**
 * The instants `on` turns true after being false for at least `minSeparationMs`, so one flash
 * that spans two pictures, or one beep that spans five blocks, is one onset.
 */
export function onsets(
  samples: readonly { atMs: number; on: boolean }[],
  minSeparationMs: number,
): number[] {
  const out: number[] = [];
  let lastOn = Number.NEGATIVE_INFINITY;
  for (const s of samples) {
    if (!s.on) continue;
    if (s.atMs - lastOn >= minSeparationMs) out.push(s.atMs);
    lastOn = s.atMs;
  }
  return out;
}

export interface Pairing {
  /** Audio onset minus picture onset, in ms: positive means the sound came late. */
  offsets: number[];
  unmatchedPictures: number;
  unmatchedBeeps: number;
}

/**
 * Pairs every flash with the nearest beep within `reachMs` (one beep to one flash). The reach
 * is under half a pulse, so a pair is never a flash with the wrong neighbour's beep.
 */
export function pair(flashes: readonly number[], beeps: readonly number[], reachMs: number): Pairing {
  const taken = new Set<number>();
  const offsets: number[] = [];
  let unmatchedPictures = 0;
  for (const flash of flashes) {
    let best = -1;
    let bestGap = Number.POSITIVE_INFINITY;
    beeps.forEach((beep, i) => {
      const gap = Math.abs(beep - flash);
      if (!taken.has(i) && gap < bestGap) {
        best = i;
        bestGap = gap;
      }
    });
    const beep = beeps[best];
    if (beep === undefined || bestGap > reachMs) {
      unmatchedPictures++;
      continue;
    }
    taken.add(best);
    offsets.push(beep - flash);
  }
  return { offsets, unmatchedPictures, unmatchedBeeps: beeps.length - taken.size };
}

export interface SyncVerdict {
  pairs: number;
  /** Largest absolute offset, ms, and the signed median and 95th percentile of the absolute ones. */
  worstMs: number;
  medianMs: number;
  p95Ms: number;
  /** Pairs whose offset is beyond the limit. */
  beyondLimit: number;
}

/** Summary of `offsets` against `limitMs`, ignoring the first `skip` (the pipeline settling). */
export function judgeSync(offsets: readonly number[], limitMs: number, skip: number): SyncVerdict {
  const kept = offsets.slice(skip);
  const abs = kept.map(Math.abs).sort((x, y) => x - y);
  const signed = [...kept].sort((x, y) => x - y);
  const at = (xs: number[], q: number) => xs[Math.min(xs.length - 1, Math.floor(q * xs.length))] ?? 0;
  return {
    pairs: kept.length,
    worstMs: abs.at(-1) ?? 0,
    medianMs: at(signed, 0.5),
    p95Ms: at(abs, 0.95),
    beyondLimit: abs.filter((x) => x > limitMs).length,
  };
}

/**
 * The track carrying the share's audio: the one whose steady 880 Hz is strongest over the
 * run. The median, not the peak, because a microphone ladder tone near 880 Hz leaks into
 * that bin for a fraction of the time while application A is there all the time.
 */
export function shareTrackIndex(tracks: readonly (readonly AudioBlock[])[]): number | null {
  const median = (blocks: readonly AudioBlock[]) => {
    const xs = blocks.map((b) => b.a).sort((x, y) => x - y);
    return xs[Math.floor(xs.length / 2)] ?? 0;
  };
  let best: number | null = null;
  let bestLevel = TONE_PRESENT;
  tracks.forEach((blocks, i) => {
    const level = median(blocks);
    if (level > bestLevel) {
      best = i;
      bestLevel = level;
    }
  });
  return best;
}

/**
 * Blocks per stretch in which application A must be heard at least once (12 x 21 ms = 256 ms).
 * The browser's source node under-runs now and then and delivers a silent block between two
 * full ones (about one block in ten on a clean local call), so "present in every block" would
 * measure the probe. A stretch with no A at all is a real gap.
 */
export const STRETCH_BLOCKS = 12;

export interface Heard {
  blocks: number;
  /** Fraction of stretches of `STRETCH_BLOCKS` blocks in which application A's tone is present. */
  aPresent: number;
  /** Blocks in which the second application's tone is loud enough to be heard, and its peak. */
  bBlocks: number;
  bPeak: number;
}

/** What the share's audio track carried. */
export function heard(blocks: readonly AudioBlock[]): Heard {
  let stretches = 0;
  let heardStretches = 0;
  for (let i = 0; i + STRETCH_BLOCKS <= blocks.length; i += STRETCH_BLOCKS) {
    stretches++;
    if (blocks.slice(i, i + STRETCH_BLOCKS).some((b) => b.a >= TONE_PRESENT)) heardStretches++;
  }
  return {
    blocks: blocks.length,
    aPresent: stretches === 0 ? 0 : heardStretches / stretches,
    bBlocks: blocks.filter((b) => b.b >= TONE_PRESENT).length,
    bPeak: blocks.reduce((m, b) => Math.max(m, b.b), 0),
  };
}

/** A beep is on in a block at this amplitude (the beep is sent at 0.3). */
export const LOUD = 0.1;

/** The onsets of beeps in `blocks`, and of flashes in the `width`-wide pictures. */
export const beepOnsets = (blocks: readonly AudioBlock[]) =>
  onsets(blocks.map((b) => ({ atMs: b.atMs, on: b.beep >= LOUD })), PULSE_EVERY_MS / 2);

export const flashOnsets = (pictures: readonly Picture[], width: number) =>
  onsets(
    pictures.filter((p) => p.width === width).map((p) => ({ atMs: p.atMs, on: p.luma >= FLASH_LUMA })),
    PULSE_EVERY_MS / 2,
  );

/**
 * The SC-005 verdict on one far-end video stream: how often it asked us for a keyframe, and
 * whether its decoded-frame count kept moving.
 *
 * Pure, so it can be calibrated against known histories in milliseconds before a ten-minute
 * call is asked to depend on it. The call reads `pliCount` and `framesDecoded` from the far
 * end's own `getStats` inbound-rtp report, which is the far end's evidence, not ours.
 */

/** One reading of the far end's inbound-rtp stats for Elementium's video stream. */
export interface FarEndSample {
  /** Milliseconds since the stream was first seen. */
  atMs: number;
  /** Picture Loss Indications the far end has sent so far. */
  pliCount: number;
  framesDecoded: number;
}

/** SC-005 allows the opening keyframe exchange to be noisy. */
export const WARMUP_MS = 10_000;
/** SC-005: no more than one keyframe request per this long, after the warm-up. */
export const PLI_WINDOW_MS = 30_000;
/** How long the decoded-frame count may stand still before the stream counts as stalled. */
export const STALL_MS = 5_000;

/** The ways `samples` break SC-005. Empty means the stream passes. */
export function judgeFarEnd(samples: FarEndSample[]): string[] {
  const decoding = samples.filter((s) => s.framesDecoded > 0);
  if (decoding.length === 0) {
    return ["the far end never decoded a frame"];
  }
  return [...tooManyRequests(samples), ...stalls(decoding)];
}

/** The first window after the warm-up in which the far end asked for more than one keyframe. */
function tooManyRequests(samples: FarEndSample[]): string[] {
  const after = samples.filter((s) => s.atMs >= WARMUP_MS);
  for (const [i, from] of after.entries()) {
    for (const to of after.slice(i + 1)) {
      if (to.atMs - from.atMs > PLI_WINDOW_MS) break;
      const asked = to.pliCount - from.pliCount;
      if (asked > 1) {
        return [
          `${asked} keyframe requests between ${(from.atMs / 1000).toFixed(1)}s and ` +
            `${(to.atMs / 1000).toFixed(1)}s; SC-005 allows one per ${PLI_WINDOW_MS / 1000}s`,
        ];
      }
    }
  }
  return [];
}

/** The first stretch where the decoded-frame count stood still for `STALL_MS` or longer. */
function stalls(decoding: FarEndSample[]): string[] {
  let runStart = decoding[0];
  for (const s of decoding) {
    if (runStart === undefined || s.framesDecoded !== runStart.framesDecoded) {
      runStart = s;
    } else if (s.atMs - runStart.atMs >= STALL_MS) {
      return [
        `decoded-frame count stood at ${s.framesDecoded} from ` +
          `${(runStart.atMs / 1000).toFixed(1)}s to ${(s.atMs / 1000).toFixed(1)}s`,
      ];
    }
  }
  return [];
}

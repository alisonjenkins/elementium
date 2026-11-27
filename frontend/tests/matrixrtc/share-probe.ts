/**
 * The in-page half of the share measurement: it records, on the far end's own clock, what
 * each inbound audio and video track carries. `share-sync.ts` does the arithmetic.
 *
 * Audio: every inbound audio track goes through a `ScriptProcessorNode` (1024-sample blocks,
 * 21 ms). Per block the page stores the amplitude at the three frequencies `share-sync.ts`
 * names, stamped with the time the block reaches the output (`playbackTime`, on the audio
 * clock, put onto `performance.now()` by the smallest offset seen between the two).
 *
 * Video: every inbound video track plays in a tiny element, and `requestVideoFrameCallback`
 * stamps each picture with its `expectedDisplayTime` (the same clock) and its mean brightness.
 *
 * Both run in one frame, so they share a clock; no clock is compared across machines. What is
 * not measured: the speakers' and the monitor's own latency after the browser hands them the
 * sound and the picture. Those are the far end's hardware, not Elementium's pipeline.
 */
import type { AudioBlock, Picture } from "./share-sync";
import { APP_A_HZ, APP_B_HZ, BEEP_HZ, GOERTZEL_SOURCE } from "./share-sync";
import type { Participant } from "./element-call";

export interface ProbedTracks {
  audio: { trackId: string; blocks: AudioBlock[] }[];
  video: { trackId: string; pictures: Picture[] }[];
}

/** Starts recording on every inbound track `p` has now; returns how many of each it attached. */
export async function startShareProbe(p: Participant): Promise<{ audio: number; video: number }> {
  return p.widget().evaluate(
    async ({ goertzelSource, hz }) => {
      type Rec = {
        audio: { trackId: string; blocks: unknown[] }[];
        video: { trackId: string; pictures: unknown[] }[];
      };
      const w = window as unknown as { __pcs?: RTCPeerConnection[]; __shareProbe?: Rec };
      if (w.__shareProbe) {
        return { audio: w.__shareProbe.audio.length, video: w.__shareProbe.video.length };
      }
      const goertzel = new Function(`return ${goertzelSource}`)() as (
        samples: Float32Array,
        rate: number,
        hz: number,
      ) => number;
      const rec: Rec = { audio: [], video: [] };
      const ctx = new AudioContext({ sampleRate: 48000 });
      await ctx.resume();
      const canvas = document.createElement("canvas");
      canvas.width = 16;
      canvas.height = 9;
      const g = canvas.getContext("2d", { willReadFrequently: true });

      for (const pc of w.__pcs ?? []) {
        for (const receiver of pc.getReceivers()) {
          const track = receiver.track;
          if (!track || track.readyState !== "live") continue;
          const stream = new MediaStream([track]);
          if (track.kind === "audio") {
            if (rec.audio.some((x) => x.trackId === track.id)) continue;
            // As in `audio-probe.ts`: a remote track delivers nothing unless a media element
            // holds it too.
            const element = new Audio();
            element.srcObject = stream;
            element.muted = true;
            void element.play().catch(() => undefined);
            const entry = { trackId: track.id, blocks: [] as unknown[] };
            rec.audio.push(entry);
            const node = ctx.createScriptProcessor(1024, 1, 1);
            // `playbackTime` runs on the audio clock, which is steady; `performance.now()` at
            // the callback is that plus a scheduling delay that is never negative. The
            // smallest difference seen so far is the best estimate of the offset between them.
            let offset = Number.POSITIVE_INFINITY;
            node.onaudioprocess = (e) => {
              const samples = e.inputBuffer.getChannelData(0);
              offset = Math.min(offset, performance.now() - e.playbackTime * 1000);
              const atMs = e.playbackTime * 1000 + offset;
              entry.blocks.push({
                atMs,
                a: goertzel(samples, ctx.sampleRate, hz.a),
                beep: goertzel(samples, ctx.sampleRate, hz.beep),
                b: goertzel(samples, ctx.sampleRate, hz.b),
              });
            };
            ctx.createMediaStreamSource(stream).connect(node);
            // A processor only runs while it is connected on; it writes silence.
            node.connect(ctx.destination);
          } else if (track.kind === "video") {
            if (rec.video.some((x) => x.trackId === track.id)) continue;
            const video = document.createElement("video");
            video.muted = true;
            video.playsInline = true;
            video.srcObject = stream;
            Object.assign(video.style, {
              position: "fixed",
              right: "0",
              bottom: "0",
              width: "64px",
              height: "36px",
              opacity: "0.01",
              pointerEvents: "none",
            });
            document.body.appendChild(video);
            const entry = { trackId: track.id, pictures: [] as unknown[] };
            rec.video.push(entry);
            const onFrame = (_now: number, meta: VideoFrameCallbackMetadata) => {
              if (g) {
                g.drawImage(video, 0, 0, 16, 9);
                const px = g.getImageData(0, 0, 16, 9).data;
                let sum = 0;
                for (let i = 0; i < px.length; i += 4) {
                  sum += 0.299 * (px[i] ?? 0) + 0.587 * (px[i + 1] ?? 0) + 0.114 * (px[i + 2] ?? 0);
                }
                entry.pictures.push({
                  atMs: meta.expectedDisplayTime,
                  luma: sum / (px.length / 4) / 255,
                  width: meta.width,
                });
              }
              video.requestVideoFrameCallback(onFrame);
            };
            video.requestVideoFrameCallback(onFrame);
            void video.play().catch(() => undefined);
          }
        }
      }
      w.__shareProbe = rec;
      return { audio: rec.audio.length, video: rec.video.length };
    },
    { goertzelSource: GOERTZEL_SOURCE, hz: { a: APP_A_HZ, beep: BEEP_HZ, b: APP_B_HZ } },
  );
}

/** Everything recorded so far. */
export async function readShareProbe(p: Participant): Promise<ProbedTracks> {
  return p.widget().evaluate(() => {
    const w = window as unknown as {
      __shareProbe?: {
        audio: { trackId: string; blocks: unknown[] }[];
        video: { trackId: string; pictures: unknown[] }[];
      };
    };
    return w.__shareProbe ?? { audio: [], video: [] };
  }) as Promise<ProbedTracks>;
}

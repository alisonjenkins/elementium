/**
 * Does the far end keep asking Elementium for keyframes? (SC-005, backlog M2.)
 *
 *     ELEMENTIUM_APP_CALL=1 pnpm exec playwright test tests/matrixrtc/keyframe-rate.spec.ts
 *
 * The fault: the far end of a call receives one keyframe and then a frozen picture, and its
 * receiver asks for a new keyframe about once a second. The measurement is the far end's own
 * `getStats` inbound-rtp report -- `pliCount` and `framesDecoded` -- not anything Elementium
 * says about itself, so a sender whose counters all read healthy cannot pass this by
 * reporting well. The verdict is `keyframe-verdict.ts`, calibrated in
 * `keyframe-verdict.test.ts`.
 *
 * One far participant, camera only: the question is about a single stream, and every extra
 * participant changes what the SFU forwards.
 *
 * Elementium's own `call-diagnostics` lines for the same window are printed on failure, so
 * the two ends' counts can be compared: `keyframe_requests_received` there must agree with
 * `pliCount` here within the window (contracts/call-diagnostics.md).
 *
 * Both devices are fake. The microphone is a generated signal (`ELEMENTIUM_FAKE_MIC`); the
 * camera is the `v4l2loopback` node named by `ELEMENTIUM_FAKE_CAMERA`, which the caller feeds
 * with `ffmpeg -re -f lavfi -i testsrc2=size=1280x720:rate=30 -c:v mjpeg -pix_fmt yuvj422p -f v4l2
 * /dev/videoN`. `startElementium` refuses a video run without it, so this spec cannot open
 * a real camera.
 */
import { expect, test, type Browser } from "@playwright/test";
import { readFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { startElementWeb, freshSessions, type Credentials } from "./element-web";
import { joinCall, type Participant } from "./element-call";
import { ensureJoined, openRoomClean } from "./far-participants";
import { startElementium, type ElementiumApp } from "./elementium-app";
import { fakeMicEnv, silentPlaybackEnv } from "./fake-audio";
import { LADDERS } from "./tone-ladder";
import { judgeFarEnd, type FarEndSample } from "./keyframe-verdict";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const REPO = path.resolve(HERE, "../../..");
const FIXTURE = path.join(REPO, "target/test-env-fixture.json");

/** How long Elementium may take to be in the call and publishing. A cold checkout compiles. */
const APP_READY_MS = 12 * 60 * 1000;
/** How long the far end may take to decode a first frame. */
const FIRST_FRAME_MS = 150_000;
/**
 * How long the stream is watched. SC-005 is a ten-minute call; the default is shorter so a
 * diagnosis run is affordable, and `ELEMENTIUM_KEYFRAME_WATCH_MS=600000` is the full criterion.
 */
const WATCH_MS = Number(process.env["ELEMENTIUM_KEYFRAME_WATCH_MS"] ?? "120000");
const SAMPLE_EVERY_MS = 1000;
/**
 * How many browser participants receive Elementium's video. One by default: the question is
 * about a single stream. `ELEMENTIUM_KEYFRAME_FAR=3` widens the SFU's fan-out, and every
 * receiver is judged on its own. Provision enough testers (`ELEMENTIUM_TEST_PARTICIPANTS`).
 */
const FAR_COUNT = Number(process.env["ELEMENTIUM_KEYFRAME_FAR"] ?? "1");
/**
 * The width of Elementium's test feed. With several far participants each also receives the
 * others' Chromium fake camera (640x480), so Elementium's stream is picked out by width.
 */
const ELEMENTIUM_FEED_WIDTH = 1280;

interface Fixture {
  room_id: string;
  participants: Credentials[];
}

interface InboundReading {
  pliCount: number;
  framesDecoded: number;
  keyFramesDecoded: number;
}

let app: ElementiumApp;
let far: Participant[] = [];
let server: Awaited<ReturnType<typeof startElementWeb>>;
let browserRef: Browser;

const wait = (ms: number) => new Promise((r) => setTimeout(r, ms));

/** The far end's reading of the one inbound video stream it has, or `undefined` before it exists. */
async function readInbound(p: Participant): Promise<InboundReading | undefined> {
  return p.widget().evaluate(async ([wanted, width]: [number, number]) => {
    const store = window as unknown as { __pcs?: RTCPeerConnection[] };
    for (const pc of store.__pcs ?? []) {
      const report = await pc.getStats();
      let found: InboundReading | undefined;
      report.forEach((r: Record<string, unknown>) => {
        if (r["type"] !== "inbound-rtp" || r["kind"] !== "video") return;
        if (wanted > 1 && Number(r["frameWidth"] ?? 0) !== width) return;
        found = {
          pliCount: Number(r["pliCount"] ?? 0),
          framesDecoded: Number(r["framesDecoded"] ?? 0),
          keyFramesDecoded: Number(r["keyFramesDecoded"] ?? 0),
        };
      });
      if (found) return found;
    }
    return undefined;
  }, [FAR_COUNT, ELEMENTIUM_FEED_WIDTH]) as Promise<InboundReading | undefined>;
}

test.describe.serial("the far end's keyframe requests", () => {
  test.skip(
    process.env["ELEMENTIUM_APP_CALL"] !== "1",
    "run with ELEMENTIUM_APP_CALL=1: this starts the application and uses the camera",
  );

  test.beforeAll(async ({ browser }) => {
    test.setTimeout(APP_READY_MS + 10 * 60 * 1000);
    browserRef = browser;
    const env = JSON.parse(await readFile(FIXTURE, "utf8")) as Fixture;

    // tester1 is Elementium's, from `scripts/patch-element-web.sh`; the rest are the far end.
    const peers = (await freshSessions(FAR_COUNT + 1)).slice(1);
    server = await startElementWeb();
    // One at a time: they share a homeserver and an SFU (see `app-call-video.spec.ts`).
    for (const who of peers) {
      await ensureJoined(who, env.room_id);
      const p = await openRoomClean(await browserRef.newContext(), server, who, env.room_id);
      await joinCall(p);
      far.push(p);
    }

    // A generated signal as the microphone, so only the camera is a real device.
    app = startElementium({
      video: true,
      env: { ...(await silentPlaybackEnv()), ...(await fakeMicEnv(LADDERS.elementium)) },
    });
    await app.waitFor(
      "a camera capture pipeline",
      (e) => e.message === "video pipeline started" && e.fields["source"] === "camera",
      APP_READY_MS,
      (e) => e.message.startsWith("failed to start video capture"),
    );
    await app.waitFor(
      "sending encoded video",
      (e) => e.message === "outbound video",
      APP_READY_MS,
    );

    const deadline = Date.now() + FIRST_FRAME_MS;
    for (;;) {
      const all = await Promise.all(far.map((p) => readInbound(p)));
      if (all.every((r) => r && r.framesDecoded > 0)) break;
      if (Date.now() > deadline) {
        throw new Error(`the far end decoded no frame of Elementium's video within ${FIRST_FRAME_MS}ms`);
      }
      await wait(2000);
    }
  });

  test.afterAll(async () => {
    await app?.stop();
    for (const p of far) await p.context.close().catch(() => undefined);
    await server?.close();
  });

  test("asks for a keyframe no more than once per 30 s after the first 10 s, and keeps decoding", async () => {
    test.setTimeout(WATCH_MS + 5 * 60 * 1000);

    const samples: FarEndSample[][] = far.map(() => []);
    const lasts: (InboundReading | undefined)[] = far.map(() => undefined);
    const start = Date.now();
    while (Date.now() - start < WATCH_MS) {
      const readings = await Promise.all(far.map((p) => readInbound(p)));
      readings.forEach((r, i) => {
        lasts[i] = r ?? lasts[i];
        const last = lasts[i];
        if (last) {
          samples[i]!.push({
            atMs: Date.now() - start,
            pliCount: last.pliCount,
            framesDecoded: last.framesDecoded,
          });
        }
      });
      await wait(SAMPLE_EVERY_MS);
    }

    const summaries = samples.map((s, i) => {
      const first = s[0];
      const final = s[s.length - 1];
      return first && final
        ? `${s.length} samples over ${((final.atMs - first.atMs) / 1000).toFixed(0)}s: ` +
            `pliCount ${first.pliCount} -> ${final.pliCount}, ` +
            `framesDecoded ${first.framesDecoded} -> ${final.framesDecoded}, ` +
            `keyFramesDecoded ${lasts[i]?.keyFramesDecoded ?? 0}`
        : "no samples";
    });
    const summary = summaries.map((s, i) => `receiver ${i + 1}: ${s}`).join("\n");
    console.log(`  far end (${far.length} receivers):\n${summary}`);

    const failures = samples.flatMap((s, i) => judgeFarEnd(s).map((f) => `receiver ${i + 1}: ${f}`));
    const diagnostics = app.events
      .filter((e) => e.message === "call-diagnostics" && e.fields["scope"] === "outbound_video")
      .slice(-4)
      // Numbers and booleans only, the same redaction `elementium-app.ts` applies to its tails.
      .map((e) =>
        Object.entries(e.fields)
          .filter(([, v]) => typeof v === "number" || typeof v === "boolean")
          .map(([k, v]) => `${k}=${String(v)}`)
          .join(" "),
      );
    // Always printed, passing or not: a green run is only a baseline if it says which encoder
    // it measured. Both values are short enumerated names, not secrets.
    const encoder = app.events.find((e) => e.message === "video encoder created for camera");
    console.log(
      `  encoder: kind=${String(encoder?.fields["encoder_kind"])} codec=${String(encoder?.fields["codec"])}`,
    );
    console.log(`  Elementium's last outbound call-diagnostics lines:\n${diagnostics.join("\n")}`);
    expect(
      failures,
      `${summary}\nElementium's last outbound call-diagnostics lines:\n${diagnostics.join("\n")}`,
    ).toEqual([]);
  });
});

/**
 * Does the far end keep asking the new application for keyframes? (SC-005, T117,
 * specs/009-standalone-3d-rewrite.)
 *
 *     ELEMENTIUM_KEYFRAME_WATCH_MS=600000 just test-native-keyframe-rate
 *
 * The measurement is `keyframe-rate.spec.ts`'s: the far end's own `getStats` inbound-rtp
 * `pliCount` and `framesDecoded`, judged by `keyframe-verdict.ts`. Only the sender differs: the
 * native application (`native-app.ts`) with its generated camera and a tone-ladder microphone,
 * so no camera, microphone or loopback device is touched. One far participant, so the only
 * inbound video it has is the application's.
 */
import { expect, test } from "@playwright/test";
import { readFile, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { startElementWeb, freshSessions, type Credentials } from "./element-web";
import { joinCall, type Participant } from "./element-call";
import { launchTonePublisher, openRoom } from "./audio-probe";
import { startNativeApp, type NativeApp } from "./native-app";
import { fakeMicEnv, silentPlaybackEnv } from "./fake-audio";
import { LADDERS, ladderWav } from "./tone-ladder";
import { judgeFarEnd, type FarEndSample } from "./keyframe-verdict";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const REPO = path.resolve(HERE, "../../..");
const FIXTURE = path.join(REPO, "target/test-env-fixture.json");
const HOMESERVER = "http://localhost:8008";
const APP_USER = "tester1";
const APP_PASSWORD = "test-password-1";

/** How long the far end may take to decode a first frame after the application joins. */
const FIRST_FRAME_MS = 150_000;
/** SC-005 is a ten-minute call; `ELEMENTIUM_KEYFRAME_WATCH_MS=600000` is the full criterion. */
const WATCH_MS = Number(process.env["ELEMENTIUM_KEYFRAME_WATCH_MS"] ?? "120000");
const SAMPLE_EVERY_MS = 1000;

interface Fixture {
  room_id: string;
  participants: Credentials[];
}

interface InboundReading {
  pliCount: number;
  framesDecoded: number;
  keyFramesDecoded: number;
}

let app: NativeApp;
let far: Participant;
let browserFar: Awaited<ReturnType<typeof launchTonePublisher>>;
let server: Awaited<ReturnType<typeof startElementWeb>>;

const wait = (ms: number) => new Promise((r) => setTimeout(r, ms));

/** The far end's reading of its one inbound video stream, or `undefined` before it exists. */
async function readInbound(p: Participant): Promise<InboundReading | undefined> {
  return p.widget().evaluate(async () => {
    const store = window as unknown as { __pcs?: RTCPeerConnection[] };
    for (const pc of store.__pcs ?? []) {
      const report = await pc.getStats();
      let found: InboundReading | undefined;
      report.forEach((r: Record<string, unknown>) => {
        if (r["type"] !== "inbound-rtp" || r["kind"] !== "video") return;
        found = {
          pliCount: Number(r["pliCount"] ?? 0),
          framesDecoded: Number(r["framesDecoded"] ?? 0),
          keyFramesDecoded: Number(r["keyFramesDecoded"] ?? 0),
        };
      });
      if (found) return found;
    }
    return undefined;
  }) as Promise<InboundReading | undefined>;
}

test.describe.serial("the far end's keyframe requests to the new app", () => {
  test.skip(
    process.env["ELEMENTIUM_NATIVE_CALL"] !== "1",
    "run with `just test-native-keyframe-rate`: this builds and starts the application",
  );

  test.beforeAll(async () => {
    test.setTimeout(15 * 60 * 1000);
    const env = JSON.parse(await readFile(FIXTURE, "utf8")) as Fixture;
    const micEnv = { ...(await fakeMicEnv(LADDERS.elementium)), ...(await silentPlaybackEnv()) };
    const [, whoFar] = await freshSessions(2);
    if (!whoFar) throw new Error("this needs one participant besides the application");

    const wav = path.join(os.tmpdir(), "elementium-keyframe-far-ladder.wav");
    await writeFile(wav, ladderWav(LADDERS.peerB, { cycles: 25 }));
    server = await startElementWeb();
    browserFar = await launchTonePublisher(wav);
    far = await openRoom(await browserFar.newContext(), server, whoFar, env.room_id);
    await joinCall(far);

    app = await startNativeApp({ env: micEnv });
    await app.control.signIn(HOMESERVER, APP_USER, APP_PASSWORD);
    await app.control.openRoom(env.room_id);
    await app.control.join(env.room_id);

    const deadline = Date.now() + FIRST_FRAME_MS;
    for (;;) {
      const r = await readInbound(far);
      if (r && r.framesDecoded > 0) break;
      if (Date.now() > deadline) {
        throw new Error(`the far end decoded no frame of the application's video within ${FIRST_FRAME_MS}ms`);
      }
      await wait(2000);
    }
  });

  test.afterAll(async () => {
    await app?.stop();
    await far?.context.close().catch(() => undefined);
    await browserFar?.close();
    await server?.close();
  });

  test("it opens no real camera or microphone", async () => {
    expect(app.openDeviceHandles()).toEqual([]);
  });

  test("asks for a keyframe no more than once per 30 s after the first 10 s, and keeps decoding", async () => {
    test.setTimeout(WATCH_MS + 5 * 60 * 1000);

    const samples: FarEndSample[] = [];
    let last: InboundReading | undefined;
    const start = Date.now();
    while (Date.now() - start < WATCH_MS) {
      last = (await readInbound(far)) ?? last;
      if (last) {
        samples.push({
          atMs: Date.now() - start,
          pliCount: last.pliCount,
          framesDecoded: last.framesDecoded,
        });
      }
      await wait(SAMPLE_EVERY_MS);
    }

    const first = samples[0];
    const final = samples[samples.length - 1];
    const summary =
      first && final
        ? `${samples.length} samples over ${((final.atMs - first.atMs) / 1000).toFixed(0)}s: ` +
          `pliCount ${first.pliCount} -> ${final.pliCount}, ` +
          `framesDecoded ${first.framesDecoded} -> ${final.framesDecoded}, ` +
          `keyFramesDecoded ${last?.keyFramesDecoded ?? 0}`
        : "no samples";
    console.log(`  far end: ${summary}`);
    const failures = judgeFarEnd(samples);
    expect(failures, `${summary}\nlast app events:\n${app.tail(10).join("\n")}`).toEqual([]);
  });
});

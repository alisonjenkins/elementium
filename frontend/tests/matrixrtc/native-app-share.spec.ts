/**
 * SC-006 (specs/009-standalone-3d-rewrite): in an application share with audio, the far end
 * sees the window updating, hears that application, does not hear a second application
 * playing at the same time, and the audio stays within 150 ms of the picture. (T127.)
 *
 * The new desktop application (`crates/elementium-app`) runs on a virtual display with
 * synthetic media (`ELEMENTIUM_TEST_SYNTHETIC_MEDIA`, see `call/screen.rs`), so no real screen,
 * window, microphone or speaker is opened. Its "desktop" has two applications playing: A, a
 * steady 880 Hz tone, and a second one at 1760 Hz. The share is A's window, so only A's audio
 * may be sent. Every 2 s the picture flashes white and a 1320 Hz beep follows within 20 ms.
 *
 * The far end is Element Call in Chromium. Its page records the flash and the beep on one
 * clock (`share-probe.ts`), and `share-sync.ts` turns that into the three verdicts:
 *  - sees: the share's decoded frame count advances in every interval, and flashes arrive;
 *  - hears the first application only: the share's audio track carries 880 Hz throughout and
 *    1760 Hz never;
 *  - sync: every flash is paired with its beep, and no pair is more than 150 ms apart.
 *
 * Not covered: the platform's own per-application capture (`PipeWire`), which the synthetic
 * backend replaces; the window being a real window; the far end's speaker and monitor latency.
 * Those stay with the manual run in quickstart section 6.
 *
 * How long the share is watched: 90 s by default, so a diagnosis run is affordable;
 * `ELEMENTIUM_SHARE_WATCH_MS=600000` is the ten minutes SC-006 names.
 *
 * Run with `ELEMENTIUM_NATIVE_CALL=1`, as `just test-native-call` does.
 */
import { expect, test, type Browser } from "@playwright/test";
import { readFile, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { startElementWeb, freshSessions, type Credentials } from "./element-web";
import { inboundAudio, joinCall, type Participant } from "./element-call";
import { inboundVideoDetail } from "./video-accounting";
import { launchTonePublisher, openRoom } from "./audio-probe";
import { startNativeApp, type NativeApp } from "./native-app";
import { fakeMicEnv, silentPlaybackEnv } from "./fake-audio";
import { LADDERS, ladderWav } from "./tone-ladder";
import { readShareProbe, startShareProbe, type ProbedTracks } from "./share-probe";
import {
  PULSE_EVERY_MS,
  beepOnsets,
  flashOnsets,
  heard,
  judgeSync,
  pair,
  shareTrackIndex,
} from "./share-sync";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const REPO = path.resolve(HERE, "../../..");
const FIXTURE = path.join(REPO, "target/test-env-fixture.json");
const HOMESERVER = "http://localhost:8008";
const APP_USER = "tester1";
const APP_PASSWORD = "test-password-1";

const WATCH_MS = Number(process.env["ELEMENTIUM_SHARE_WATCH_MS"] ?? "90000");
const SAMPLE_EVERY_MS = 5_000;
/** SC-006's bound on how far the sound may be from the picture. */
const SYNC_LIMIT_MS = 150;
/** Pulses ignored at the start while the receive buffers settle. */
const SETTLE_PULSES = 3;
/** The share's picture is 640 wide and the camera's 320 (`call/screen.rs`, `call/devices.rs`). */
const SCREEN_WIDTH = 640;
/** Decoded pictures wanted in each 5 s sample of the 10 fps share. */
const MIN_FRAMES_PER_SAMPLE = 20;
/** Of the pulses sent, at least this share must be seen at the far end, in both media. */
const MIN_PULSES_SEEN = 0.9;

interface Fixture {
  room_id: string;
  participants: Credentials[];
}

let app: NativeApp;
let roomId: string;
let peerB: Participant;
let browserB: Browser;
let server: Awaited<ReturnType<typeof startElementWeb>>;
let probed: ProbedTracks | undefined;
const decodedPerSample: number[] = [];
let watchedMs = 0;
let shareAudioSsrc: number | undefined;

const wait = (ms: number) => new Promise((r) => setTimeout(r, ms));

async function until(what: string, check: () => Promise<string | null>, timeoutMs: number) {
  const deadline = Date.now() + timeoutMs;
  let last = "nothing measured yet";
  while (Date.now() < deadline) {
    const failure = await check();
    if (failure === null) return;
    last = failure;
    await wait(1000);
  }
  throw new Error(`${what} did not happen within ${timeoutMs}ms. Last reading: ${last}`);
}

const screenStream = async () =>
  (await inboundVideoDetail(peerB)).find((v) => v.frameWidth === SCREEN_WIDTH);

test.describe.serial("the new app's application share, seen from Element Call", () => {
  test.skip(
    process.env["ELEMENTIUM_NATIVE_CALL"] !== "1",
    "run with `just test-native-call`: this builds and starts the application",
  );

  test.beforeAll(async () => {
    test.setTimeout(15 * 60 * 1000);
    const env = JSON.parse(await readFile(FIXTURE, "utf8")) as Fixture;
    roomId = env.room_id;
    const micEnv = { ...(await fakeMicEnv(LADDERS.elementium)), ...(await silentPlaybackEnv()) };
    const [, whoB] = await freshSessions(2);
    if (!whoB) throw new Error("this needs one participant besides the application");
    const wavB = path.join(os.tmpdir(), "elementium-share-peerB-ladder.wav");
    await writeFile(wavB, ladderWav(LADDERS.peerB, { cycles: 25 }));

    server = await startElementWeb();
    browserB = await launchTonePublisher(wavB);
    peerB = await openRoom(await browserB.newContext(), server, whoB, roomId);
    await joinCall(peerB);

    app = await startNativeApp({ env: micEnv });
    await app.control.signIn(HOMESERVER, APP_USER, APP_PASSWORD);
    await app.control.openRoom(roomId);
    await app.control.join(roomId);
    await until(
      "the application publishing its microphone and camera",
      async () => {
        const s = await app.control.mediaState();
        return s.microphone === "published" && s.camera === "published"
          ? null
          : `microphone ${s.microphone}, camera ${s.camera}, call ${s.call}`;
      },
      60_000,
    );
  });

  test.afterAll(async () => {
    await app?.stop();
    await peerB?.context.close();
    await browserB?.close();
    await server?.close();
  });

  test("the application shares its window and opens no real device doing it", async () => {
    test.setTimeout(4 * 60 * 1000);
    const audioBefore = new Set((await inboundAudio(peerB)).map((a) => a.ssrc));
    await app.control.startScreenShare();
    expect((await app.control.mediaState()).screen).toBe("published");
    expect(
      app.openDeviceHandles(),
      "sharing opened a camera or capture device; the synthetic window must stay off hardware",
    ).toEqual([]);
    await until(
      "Element Call decoding the share's picture",
      async () => {
        const s = await screenStream();
        return s && s.framesDecoded >= 10 ? null : `${s?.framesDecoded ?? "no"} frames of a 640-wide stream`;
      },
      90_000,
    );
    await until(
      "the share's audio arriving at Element Call",
      async () => {
        const a = (await inboundAudio(peerB)).find((x) => !audioBefore.has(x.ssrc));
        shareAudioSsrc = a?.ssrc;
        return a && a.packetsReceived > 50 ? null : "no new inbound audio stream with packets";
      },
      60_000,
    );
  });

  test("the far end watches the share for the whole time", async () => {
    test.setTimeout(WATCH_MS + 5 * 60 * 1000);
    const attached = await startShareProbe(peerB);
    // The camera and the microphone are tracks too: at least those and the share's.
    expect(attached.audio, "the far end has no inbound audio tracks to listen to").toBeGreaterThanOrEqual(2);
    expect(attached.video, "the far end has no inbound video tracks to watch").toBeGreaterThanOrEqual(2);

    const audioAt = async () => (await inboundAudio(peerB)).find((a) => a.ssrc === shareAudioSsrc);
    const audioStart = await audioAt();
    const allStart = await inboundAudio(peerB);
    const started = Date.now();
    let last = (await screenStream())?.framesDecoded ?? 0;
    while (Date.now() - started < WATCH_MS) {
      await wait(SAMPLE_EVERY_MS);
      const now = (await screenStream())?.framesDecoded ?? 0;
      decodedPerSample.push(now - last);
      last = now;
      expect((await app.control.mediaState()).screen, "the share ended during the watch").toBe("published");
    }
    watchedMs = Date.now() - started;
    const audioEnd = await audioAt();
    for (const end of await inboundAudio(peerB)) {
      const begin = allStart.find((x) => x.ssrc === end.ssrc);
      if (!begin) continue;
      const total = end.totalSamplesReceived - begin.totalSamplesReceived;
      const concealed = end.concealedSamples - begin.concealedSamples;
      console.log(
        `  [share] inbound audio ssrc ${end.ssrc}${end.ssrc === shareAudioSsrc ? " (the share)" : ""}: ` +
          `${end.packetsReceived - begin.packetsReceived} packets, ${((100 * concealed) / Math.max(1, total)).toFixed(1)}% concealed`,
      );
    }
    if (audioStart && audioEnd) {
      const total = audioEnd.totalSamplesReceived - audioStart.totalSamplesReceived;
      const concealed = audioEnd.concealedSamples - audioStart.concealedSamples;
      console.log(
        `  [share] share audio at the far end: ${audioEnd.packetsReceived - audioStart.packetsReceived} packets, ` +
          `${concealed} of ${total} samples concealed (${((100 * concealed) / Math.max(1, total)).toFixed(1)}%)`,
      );
    }
    probed = await readShareProbe(peerB);
    // For diagnosis: the raw per-block and per-picture readings of this run.
    await writeFile(path.join(REPO, "target/share-probe.json"), JSON.stringify(probed));
    console.log(
      `  [share] watched ${(watchedMs / 1000).toFixed(0)} s; ` +
        `${probed.audio.map((t) => `${t.trackId.slice(0, 6)}:${t.blocks.length} blocks`).join(", ")}; ` +
        `${probed.video.map((t) => `${t.trackId.slice(0, 6)}:${t.pictures.length} pictures`).join(", ")}`,
    );
  });

  test("the far end sees the window updating throughout", () => {
    expect(probed, "the watch did not finish").toBeDefined();
    expect(decodedPerSample.length).toBeGreaterThan(0);
    expect(
      Math.min(...decodedPerSample),
      `pictures decoded per ${SAMPLE_EVERY_MS / 1000} s sample: ${decodedPerSample.join(",")}`,
    ).toBeGreaterThanOrEqual(MIN_FRAMES_PER_SAMPLE);
    const sent = Math.floor(watchedMs / PULSE_EVERY_MS);
    const flashes = Math.max(0, ...probed!.video.map((t) => flashOnsets(t.pictures, SCREEN_WIDTH).length));
    expect(flashes, `${flashes} of about ${sent} flashes were rendered`).toBeGreaterThanOrEqual(
      Math.floor(sent * MIN_PULSES_SEEN),
    );
  });

  test("the far end hears the first application, and only it", () => {
    expect(probed, "the watch did not finish").toBeDefined();
    const tracks = probed!.audio.map((t) => t.blocks);
    const at = shareTrackIndex(tracks);
    expect(at, "no inbound audio track carries application A's steady 880 Hz").not.toBeNull();
    const h = heard(tracks[at!] ?? []);
    console.log(
      `  [share] share audio track: ${h.blocks} blocks, A present in ${(h.aPresent * 100).toFixed(1)}%, ` +
        `second application in ${h.bBlocks} blocks (peak ${h.bPeak.toFixed(3)})`,
    );
    expect(h.aPresent, "application A was not audible throughout").toBeGreaterThanOrEqual(0.95);
    expect(
      h.bBlocks,
      `the second application's 1760 Hz was in ${h.bBlocks} blocks of the share's audio (peak ${h.bPeak.toFixed(3)})`,
    ).toBe(0);
  });

  test("the sound stays within 150 ms of the picture", () => {
    expect(probed, "the watch did not finish").toBeDefined();
    const tracks = probed!.audio.map((t) => t.blocks);
    const at = shareTrackIndex(tracks);
    expect(at, "no share audio track to measure").not.toBeNull();
    const beeps = beepOnsets(tracks[at!] ?? []);
    const flashes = Math.max(
      ...probed!.video.map((t) => flashOnsets(t.pictures, SCREEN_WIDTH).length),
    );
    const flashTimes =
      probed!.video
        .map((t) => flashOnsets(t.pictures, SCREEN_WIDTH))
        .find((f) => f.length === flashes) ?? [];
    const { offsets, unmatchedPictures, unmatchedBeeps } = pair(
      flashTimes,
      beeps,
      PULSE_EVERY_MS / 2 - 100,
    );
    const verdict = judgeSync(offsets, SYNC_LIMIT_MS, SETTLE_PULSES);
    const report =
      `${flashTimes.length} flashes, ${beeps.length} beeps, ${offsets.length} pairs ` +
      `(${unmatchedPictures} flashes and ${unmatchedBeeps} beeps unpaired); ` +
      `audio minus picture: median ${verdict.medianMs.toFixed(0)} ms, ` +
      `95th percentile ${verdict.p95Ms.toFixed(0)} ms, worst ${verdict.worstMs.toFixed(0)} ms; ` +
      `${verdict.beyondLimit} beyond ${SYNC_LIMIT_MS} ms`;
    console.log(`  [share] ${report}`);
    const sent = Math.floor(watchedMs / PULSE_EVERY_MS);
    expect(offsets.length, `too few pulses paired: ${report}`).toBeGreaterThanOrEqual(
      Math.floor(sent * MIN_PULSES_SEEN) - SETTLE_PULSES,
    );
    expect(verdict.beyondLimit, report).toBe(0);
  });

  test("the picture and the sound go away when the application stops sharing", async () => {
    test.setTimeout(3 * 60 * 1000);
    await app.control.stopScreenShare();
    expect((await app.control.mediaState()).screen).toBe("muted");
    await until(
      "the share's picture stopping at Element Call",
      async () => {
        const before = (await screenStream())?.framesDecoded;
        if (before === undefined) return null;
        await wait(3_000);
        return (await screenStream())?.framesDecoded === before ? null : "pictures still arriving";
      },
      60_000,
    );
    expect(app.openDeviceHandles()).toEqual([]);
  });

  test("it leaves the call", async () => {
    await app.control.leave();
    expect((await app.control.mediaState()).joined).toBe(false);
  });
});

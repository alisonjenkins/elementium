/**
 * The new desktop application (Bevy, `crates/elementium-app`) in a real call with Element
 * Call, on the local MatrixRTC stack: does media flow both ways, and does the key rotate when
 * someone joins and when someone leaves? (T116, specs/009-standalone-3d-rewrite.)
 *
 * The application runs on a virtual display and is driven over its test control socket. Its
 * microphone is a tone ladder read from a file and its camera is a generated moving picture
 * (`ELEMENTIUM_TEST_SYNTHETIC_MEDIA`), so nothing on this machine is opened: the first test
 * checks that, from `/proc`, rather than trusting it. Its screen share is the same kind of
 * thing: a generated 640x360 picture and a tone, started and stopped over the control socket.
 *
 * Two Element Call participants, both Chromium with a file for a microphone and a fake camera:
 * B is in the call before the application joins, so while it is alone with the application
 * everything B receives came from the application. C joins later and leaves again, which is
 * what moves the keys.
 *
 * Run with `just test-native-call`.
 */
import { expect, test, type Browser } from "@playwright/test";
import { readFile, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { startElementWeb, freshSessions, type Credentials } from "./element-web";
import {
  inboundAudio,
  inboundVideo,
  joinCall,
  keysInstalled,
  leaveCall,
  type Participant,
} from "./element-call";
import { inboundVideoDetail } from "./video-accounting";
import { launchTonePublisher, openRoom, readProbe, startProbe } from "./audio-probe";
import { startNativeApp, type NativeApp } from "./native-app";
import { fakeMicEnv, silentPlaybackEnv } from "./fake-audio";
import { LADDERS, assess, describe as describeVerdict, ladderWav } from "./tone-ladder";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const REPO = path.resolve(HERE, "../../..");
const FIXTURE = path.join(REPO, "target/test-env-fixture.json");
const HOMESERVER = "http://localhost:8008";

/** The application takes `tester1`; Element Call takes `tester2` and `tester3`. */
const APP_USER = "tester1";
const APP_PASSWORD = "test-password-1";

const LISTEN_MS = 15_000;
const MAX_GAP_MS = 300;
/** Audio packets (20 ms each) that must arrive between two polls before the signal is "flowing". */
const MIN_FLOWING_PACKETS = 25;
/** Element Call rotates for a joiner only when its key is older than this; wait past it. */
const KEY_AGE_MS = 12_000;
/** Decoded frames wanted from a 5 s window of the application's 15 fps picture. */
const MIN_DECODED_FRAMES = 20;
/**
 * The synthetic screen is 640 wide and the synthetic camera 320 (`call/screen.rs` and
 * `call/devices.rs`), which is how the two inbound video streams are told apart.
 */
const SCREEN_WIDTH = 640;
/** Pictures of the share Element Call must have decoded before it counts as received. */
const MIN_SCREEN_FRAMES = 10;

interface Fixture {
  room_id: string;
  participants: Credentials[];
}

let app: NativeApp;
let roomId: string;
let peerB: Participant;
let peerC: Participant;
let browserB: Browser;
let browserC: Browser;
let server: Awaited<ReturnType<typeof startElementWeb>>;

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

/**
 * Resolves once the counter `read` returns stops advancing between two readings `SETTLE_MS`
 * apart, or has no value at all (the stream is gone).
 */
const SETTLE_MS = 3_000;
async function settles(what: string, read: () => Promise<number | undefined>, timeoutMs: number) {
  const deadline = Date.now() + timeoutMs;
  let before = await read();
  while (Date.now() < deadline) {
    if (before === undefined) return;
    await wait(SETTLE_MS);
    const after = await read();
    if (after === undefined || after === before) return;
    before = after;
  }
  throw new Error(`${what} did not happen within ${timeoutMs}ms; the counter was still at ${before}`);
}

/** Keys `p` has installed for participants whose identity starts with `prefix`. */
async function keysFor(p: Participant, prefix: string) {
  return (await keysInstalled(p)).filter((k) => k.participantIdentity.startsWith(prefix));
}

const appKeyEvents = (message: string) =>
  app.events.filter((e) => e.message === message).length;

/**
 * What the listener actually had in front of it, for a failure message: per inbound track the
 * sample count, the loudest peak, and how many of each ladder's tones it heard; per stream the
 * packets and samples that arrived during the window, and the keys installed so far. "0/6"
 * alone cannot tell no audio, wrong audio and a window that opened too early apart.
 */
async function heardReport(
  tracks: Awaited<ReturnType<typeof readProbe>>,
  before: Awaited<ReturnType<typeof inboundAudio>>,
  after: Awaited<ReturnType<typeof inboundAudio>>,
): Promise<string> {
  const lines = tracks.map((t) => {
    const loud = t.observations.reduce((m, o) => Math.max(m, o.db), -160);
    const heard = Object.values(LADDERS)
      .map((l) => `${l.name} ${assess(t.observations, l).tonesSeen}/${l.tones.length}`)
      .join(", ");
    return `    track ${t.trackId.slice(0, 8)}: ${t.observations.length} samples, peak ${loud.toFixed(0)}dB, heard ${heard}`;
  });
  const streams = after.map((a) => {
    const b = before.find((x) => x.ssrc === a.ssrc);
    return (
      `    ssrc ${a.ssrc}: +${a.packetsReceived - (b?.packetsReceived ?? 0)} packets, ` +
      `+${a.totalSamplesReceived - (b?.totalSamplesReceived ?? 0)} samples, ` +
      `+${a.concealedSamples - (b?.concealedSamples ?? 0)} concealed ` +
      `(${a.silentConcealedSamples - (b?.silentConcealedSamples ?? 0)} silent)`
    );
  });
  const keys = (await keysInstalled(peerB))
    .map((k) => `${k.participantIdentity.slice(0, 12)}#${k.keyIndex}@${(k.at / 1000).toFixed(0)}s`)
    .join(" ");
  return ["  heard:", ...lines, "  stats over the window:", ...streams, `  keys installed (seconds since page load): ${keys || "none"}`].join("\n");
}

test.describe.serial("the new app in a call with Element Call", () => {
  test.skip(
    process.env["ELEMENTIUM_NATIVE_CALL"] !== "1",
    "run with `just test-native-call`: this builds and starts the application",
  );

  test.beforeAll(async () => {
    test.setTimeout(15 * 60 * 1000);
    const env = JSON.parse(await readFile(FIXTURE, "utf8")) as Fixture;
    roomId = env.room_id;

    // Bevy opens an output device of its own at start-up; send it to ALSA's null device.
    const micEnv = { ...(await fakeMicEnv(LADDERS.elementium)), ...(await silentPlaybackEnv()) };
    const [, whoB, whoC] = await freshSessions(3);
    if (!whoB || !whoC) throw new Error("this needs two participants besides the application");

    const wavB = path.join(os.tmpdir(), "elementium-peerB-ladder.wav");
    const wavC = path.join(os.tmpdir(), "elementium-peerC-ladder.wav");
    await writeFile(wavB, ladderWav(LADDERS.peerB, { cycles: 25 }));
    await writeFile(wavC, ladderWav(LADDERS.peerC, { cycles: 25 }));

    server = await startElementWeb();
    browserB = await launchTonePublisher(wavB);
    browserC = await launchTonePublisher(wavC);
    peerB = await openRoom(await browserB.newContext(), server, whoB, roomId);
    await joinCall(peerB);

    app = await startNativeApp({ env: micEnv });
    console.log("  [native-app] test control is up");
    const who = await app.control.signIn(HOMESERVER, APP_USER, APP_PASSWORD);
    console.log(`  [native-app] signed in as ${who}`);
    await app.control.openRoom(roomId);
    console.log("  [native-app] room open");
    await app.control.join(roomId);
    console.log("  [native-app] joined");
    // Joined is not publishing: wait for both local tracks, so a test reads media and not a
    // join still under way.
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
    await peerC?.context.close();
    await browserB?.close();
    await browserC?.close();
    await server?.close();
  });

  test("it opens no real camera or microphone", async () => {
    expect(
      app.openDeviceHandles(),
      "the application holds a camera or capture device open; synthetic media must keep it off hardware",
    ).toEqual([]);
  });

  test("Element Call hears the application's tone ladder, intact and in order", async () => {
    test.setTimeout(LISTEN_MS + 4 * 60 * 1000);
    // An attached track is a negotiated one, not a flowing one. The application reports its
    // microphone "published" when the track is announced, but the publisher connection to the
    // SFU can take 5-20 s more to come up (seen in `target/app-logs`: "publishing track" to
    // "publisher answer applied"), and until it does nothing is written to the wire. A window
    // opened at attach caught as little as 1.4 s of the ladder, and sometimes none. Wait for
    // audio to actually arrive, then measure.
    let seen = 0;
    await until(
      "audio from the application is arriving at Element Call",
      async () => {
        const total = (await inboundAudio(peerB)).reduce((n, s) => n + s.packetsReceived, 0);
        const flowing = total - seen >= MIN_FLOWING_PACKETS;
        seen = total;
        return flowing ? null : `${total} audio packets received so far`;
      },
      120_000,
    );
    await until(
      "Element Call has the application's audio track to listen to",
      async () => {
        const attached = await startProbe(peerB);
        return attached >= 1 ? null : `${attached} inbound audio tracks attached`;
      },
      120_000,
    );
    const statsBefore = await inboundAudio(peerB);
    await wait(LISTEN_MS);
    const statsAfter = await inboundAudio(peerB);
    const tracks = await readProbe(peerB);
    const ours = tracks
      .map((t) => assess(t.observations, LADDERS.elementium))
      .reduce((a, b) => (a.tonesSeen >= b.tonesSeen ? a : b));
    expect(
      ours.tonesSeen,
      `Element Call did not receive the application's signal:\n${describeVerdict(ours)}\n` +
        (await heardReport(tracks, statsBefore, statsAfter)),
    ).toBe(LADDERS.elementium.tones.length);
    expect(ours.orderErrors.length, describeVerdict(ours)).toBe(0);
    expect(ours.longestGapMs, describeVerdict(ours)).toBeLessThanOrEqual(MAX_GAP_MS);
  });

  test("Element Call decodes the application's video", async () => {
    test.setTimeout(3 * 60 * 1000);
    const before = await inboundVideo(peerB);
    await wait(5_000);
    const after = await inboundVideo(peerB);
    const decoded = Math.max(
      0,
      ...after.map((a) => a.framesDecoded - (before.find((b) => b.ssrc === a.ssrc)?.framesDecoded ?? 0)),
    );
    expect(
      decoded,
      `Element Call decoded ${decoded} frames of the application's picture in 5 s ` +
        `(${after.length} inbound video streams)`,
    ).toBeGreaterThanOrEqual(MIN_DECODED_FRAMES);
  });

  test("the application receives Element Call's audio and video", async () => {
    test.setTimeout(3 * 60 * 1000);
    // The application reports what it decoded in its per-call diagnostics line.
    const reading = () => {
      const e = app.latest((x) => x.target === "call_diagnostics" && typeof x.fields["line"] === "string");
      const line = String(e?.fields["line"] ?? "");
      const frames = [...line.matchAll(/\bin participant=\S+ [^|]*?frames_decoded=(\d+)/g)].map((m) =>
        Number(m[1]),
      );
      return { line: e ? "seen" : "no call_diagnostics line yet", frames };
    };
    await until(
      "the application reporting decoded frames from Element Call",
      async () => {
        const r = reading();
        return r.frames.some((n) => n > 0) ? null : `${r.line}; decoded per inbound track: ${r.frames.join(",")}`;
      },
      60_000,
    );
  });

  test("the key rotates when someone joins", async () => {
    test.setTimeout(6 * 60 * 1000);
    await wait(KEY_AGE_MS);
    const installedBefore = appKeyEvents("installed a peer call key");
    const peerBKeysBefore = (await keysFor(peerB, "@tester1")).length;

    const whoC = (await freshSessions(3))[2];
    if (!whoC) throw new Error("no third participant");
    peerC = await openRoom(await browserC.newContext(), server, whoC, roomId);
    await joinCall(peerC);

    // The joiner has the application's key, or it could not decrypt the application's media.
    await until(
      "Element Call's joiner holding a key for the application",
      async () => {
        const held = await keysFor(peerC, "@tester1");
        return held.length > 0 ? null : "no key for the application installed";
      },
      60_000,
    );
    // Element Call rotates for a joiner (its key is older than ten seconds): the application
    // must take in the new one.
    await until(
      "the application installing the key Element Call rotated to",
      async () =>
        appKeyEvents("installed a peer call key") > installedBefore
          ? null
          : `no new peer key installed (${appKeyEvents("installed a peer call key")} so far)`,
      60_000,
    );
    // The first peer must also be given the application's key afresh: not required to differ.
    expect((await keysFor(peerB, "@tester1")).length).toBeGreaterThanOrEqual(peerBKeysBefore);
  });

  test("the key rotates when someone leaves", async () => {
    test.setTimeout(4 * 60 * 1000);
    const rotatedBefore = appKeyEvents("call key rotated, switch scheduled");
    const peerBKeysBefore = (await keysFor(peerB, "@tester1")).length;
    await leaveCall(peerC);
    await until(
      "the application rotating its own key after a leaver",
      async () =>
        appKeyEvents("call key rotated, switch scheduled") > rotatedBefore
          ? null
          : "no rotation logged by the application",
      60_000,
    );
    await until(
      "Element Call installing the application's rotated key",
      async () =>
        (await keysFor(peerB, "@tester1")).length > peerBKeysBefore
          ? null
          : "no new key for the application installed at the remaining participant",
      60_000,
    );
    // And the media survives it.
    const before = await inboundVideo(peerB);
    await wait(5_000);
    const after = await inboundVideo(peerB);
    const decoded = Math.max(
      0,
      ...after.map((a) => a.framesDecoded - (before.find((b) => b.ssrc === a.ssrc)?.framesDecoded ?? 0)),
    );
    expect(decoded, "Element Call stopped decoding the application's video after the rotation").toBeGreaterThanOrEqual(
      MIN_DECODED_FRAMES,
    );
  });

  test("Element Call receives the application's screen share, and loses it when it stops", async () => {
    test.setTimeout(5 * 60 * 1000);
    const audioBefore = new Set((await inboundAudio(peerB)).map((a) => a.ssrc));
    const screenStream = async () =>
      (await inboundVideoDetail(peerB)).find((v) => v.frameWidth === SCREEN_WIDTH);
    const shareAudio = async () => (await inboundAudio(peerB)).find((a) => !audioBefore.has(a.ssrc));

    await app.control.startScreenShare();
    expect((await app.control.mediaState()).screen).toBe("published");
    expect(
      app.openDeviceHandles(),
      "sharing opened a camera or capture device; the synthetic screen must stay off hardware",
    ).toEqual([]);

    await until(
      "Element Call decoding the application's screen share",
      async () => {
        const s = await screenStream();
        return s && s.framesDecoded >= MIN_SCREEN_FRAMES
          ? null
          : `${s ? `${s.framesDecoded} frames decoded` : "no inbound video stream is 640 wide"}`;
      },
      90_000,
    );
    await until(
      "Element Call receiving the screen share's audio",
      async () => {
        const a = await shareAudio();
        return a && a.packetsReceived > 0 ? null : "no new inbound audio stream with packets";
      },
      60_000,
    );

    await app.control.stopScreenShare();
    expect((await app.control.mediaState()).screen).toBe("muted");
    // A stopped track may linger in the browser's stats, so "gone" is: absent, or no longer
    // advancing between two readings a few seconds apart.
    await settles(
      "the screen share's picture going away at Element Call",
      async () => (await screenStream())?.framesDecoded,
      60_000,
    );
    await settles(
      "the screen share's audio going away at Element Call",
      async () => (await shareAudio())?.packetsReceived,
      60_000,
    );
  });

  test("it leaves the call and releases its capture", async () => {
    await app.control.leave();
    const state = await app.control.mediaState();
    expect(state.joined).toBe(false);
    expect(state.microphone).toBe("muted");
    expect(state.camera).toBe("muted");
    expect(state.screen).toBe("muted");
  });
});

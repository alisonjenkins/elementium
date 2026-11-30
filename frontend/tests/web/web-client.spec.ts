/**
 * The browser build with the Element clients (T153, specs/009-standalone-3d-rewrite).
 *
 * US1: in an encrypted room with Element Web, it signs in, opens the room, sends a message
 * Element Web reads, and decrypts the reply.
 *
 * US2: in a call with Element Call, Element Call hears its microphone (a tone ladder read
 * from a file) and decodes its camera (Chromium's fake one), and it receives Element Call's
 * audio and video. Element Call is in the call first, so everything it receives is ours.
 *
 * The application is `just web-build-test` in Chromium, driven over its test control page
 * function (`web-app.ts`). The far end is Element Web, because the room is encrypted: a
 * message sent over plain REST could not be read by anyone.
 *
 * Chromium only. Headless Firefox reports WebGPU disabled by its blocklist, and the build has
 * no WebGL2 path, so a Firefox run cannot get past adapter selection yet.
 *
 * Run with `just test-web-client`.
 */
import { expect, test, type Browser } from "@playwright/test";
import { randomBytes } from "node:crypto";
import { readFile, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { freshSessions, startElementWeb, type Credentials } from "../matrixrtc/element-web";
import { launchTonePublisher, openRoom, readProbe, startProbe } from "../matrixrtc/audio-probe";
import { inboundAudio, inboundVideo, joinCall, type Participant } from "../matrixrtc/element-call";
import { LADDERS, assess, describe as describeVerdict, ladderWav } from "../matrixrtc/tone-ladder";
import type { AppState } from "../matrixrtc/elementium-app";
import { startWebApp, type WebApp } from "./web-app";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const REPO = path.resolve(HERE, "../../..");
const FIXTURE = path.join(REPO, "target/test-env-fixture.json");
const HOMESERVER = "http://localhost:8008";

/** The application takes `tester1`; Element Web takes `tester2`. */
const APP_USER = "tester1";
const APP_PASSWORD = "test-password-1";

/** A message crossing the homeserver and being decrypted, with a fresh device on one side. */
const DELIVERY_TIMEOUT_MS = 60_000;

/** The same listening window and limits as the desktop's call test. */
const LISTEN_MS = 15_000;
const MAX_GAP_MS = 300;
/** Audio packets (20 ms each) that must arrive between two polls before the signal is "flowing". */
const MIN_FLOWING_PACKETS = 25;
/** Decoded frames wanted from a 5 s window of a camera. */
const MIN_DECODED_FRAMES = 20;
/** Joining is signalling, the SFU, keys and a publisher connection, each a few seconds. */
const JOIN_TIMEOUT_MS = 90_000;

interface Fixture {
  room_id: string;
  participants: Credentials[];
}

const wait = (ms: number) => new Promise((r) => setTimeout(r, ms));

/** A body no earlier run can have left in the shared room. */
const unique = (label: string) => `${label} ${randomBytes(4).toString("hex")}`;

/** Wait until `check` is null, or fail with its last reading. */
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

async function readFixture(): Promise<Fixture> {
  return JSON.parse(await readFile(FIXTURE, "utf8")) as Fixture;
}

/** Sign the application in and open the room, once the first sync has listed it. */
async function signInAndOpen(app: WebApp, roomId: string): Promise<void> {
  const signedIn = await app.control.signIn(HOMESERVER, APP_USER, APP_PASSWORD);
  console.log(`  [web-app] signed in as ${signedIn}`);
  // `open_room` answers "no room" for one the first sync has not listed yet.
  await untilState(
    app,
    "the room list showing the room",
    (s) => (s.rooms.some((r) => r.id === roomId) ? null : `sync ${s.sync}, ${s.rooms.length} rooms`),
    DELIVERY_TIMEOUT_MS,
  );
  await app.control.openRoom(roomId);
  console.log("  [web-app] room open");
}

/** Wait until `check` of the application's state is null, or fail with its last reading. */
async function untilState(
  app: WebApp,
  what: string,
  check: (s: AppState) => string | null,
  timeoutMs: number,
): Promise<AppState> {
  const deadline = Date.now() + timeoutMs;
  let last = "nothing read yet";
  while (Date.now() < deadline) {
    const state = await app.control.state();
    const failure = check(state);
    if (failure === null) return state;
    last = failure;
    await wait(1000);
  }
  throw new Error(
    `${what} did not happen within ${timeoutMs}ms. Last reading: ${last}\n` +
      `page errors:\n${app.errors.slice(-10).join("\n")}`,
  );
}

const SKIP_REASON = "run with `just test-web-client`: this needs the browser build with test control";

test.describe.serial("the browser build in an encrypted room with Element Web", () => {
  test.skip(process.env["ELEMENTIUM_WEB_CLIENT"] !== "1", SKIP_REASON);

  let app: WebApp;
  let roomId: string;
  let peer: Participant;
  let server: Awaited<ReturnType<typeof startElementWeb>>;

  test.beforeAll(async ({ browser }) => {
    test.setTimeout(5 * 60 * 1000);
    roomId = (await readFixture()).room_id;
    const [, who] = await freshSessions(2);
    if (!who) throw new Error("this needs a participant besides the application");

    server = await startElementWeb();
    peer = await openRoom(await browser.newContext(), server, who, roomId);

    app = await startWebApp();
    await signInAndOpen(app, roomId);
  });

  test.afterAll(async () => {
    await app?.stop();
    await peer?.context.close();
    await server?.close();
  });

  test("Element Web reads a message the browser build sends", async () => {
    const body = unique("from the browser build");
    await app.control.sendText(roomId, body);
    await untilState(
      app,
      "the homeserver accepting the message",
      (s) =>
        s.timeline.some((e) => e.body === body && e.event_id !== undefined)
          ? null
          : `${s.timeline.length} timeline entries, none accepted with that body`,
      DELIVERY_TIMEOUT_MS,
    );
    await expect(peer.page.getByText(body, { exact: true })).toBeVisible({
      timeout: DELIVERY_TIMEOUT_MS,
    });
  });

  test("the browser build decrypts a reply from Element Web", async () => {
    const body = unique("from Element Web");
    const composer = peer.page.getByRole("textbox", { name: /message|send a message/i }).first();
    await composer.click();
    await composer.fill(body);
    await composer.press("Enter");

    const state = await untilState(
      app,
      "the reply arriving",
      (s) => {
        const entry = s.timeline.find((e) => e.body === body);
        return entry ? null : `${s.timeline.length} timeline entries, none with the reply`;
      },
      DELIVERY_TIMEOUT_MS,
    );
    const reply = state.timeline.find((e) => e.body === body);
    expect(reply?.decryption).toBe("decrypted");
    expect(reply?.sender).toBe(peer.who.user_id);
  });
});

test.describe.serial("the browser build in a call with Element Call", () => {
  test.skip(process.env["ELEMENTIUM_WEB_CLIENT"] !== "1", SKIP_REASON);

  let app: WebApp;
  let roomId: string;
  let peer: Participant;
  let peerBrowser: Browser;
  let server: Awaited<ReturnType<typeof startElementWeb>>;

  test.beforeAll(async () => {
    test.setTimeout(10 * 60 * 1000);
    roomId = (await readFixture()).room_id;
    const [, who] = await freshSessions(2);
    if (!who) throw new Error("this needs a participant besides the application");

    const appWav = path.join(os.tmpdir(), "elementium-web-app-ladder.wav");
    const peerWav = path.join(os.tmpdir(), "elementium-web-peer-ladder.wav");
    await writeFile(appWav, ladderWav(LADDERS.elementium, { cycles: 25 }));
    await writeFile(peerWav, ladderWav(LADDERS.peerB, { cycles: 25 }));

    server = await startElementWeb();
    peerBrowser = await launchTonePublisher(peerWav);
    peer = await openRoom(await peerBrowser.newContext(), server, who, roomId);
    await joinCall(peer);

    app = await startWebApp({ wavPath: appWav });
    await signInAndOpen(app, roomId);
    await app.control.join(roomId);
    console.log("  [web-app] joined");
    // Joined is not publishing: wait for both local tracks, so a test reads media and not a
    // join still under way.
    await until(
      "the browser build publishing its microphone and camera",
      async () => {
        const s = await app.control.mediaState();
        return s.microphone === "published" && s.camera === "published"
          ? null
          : `microphone ${s.microphone}, camera ${s.camera}, call ${s.call}, error ${s.error}; ` +
              `page errors: ${app.errors.slice(-3).join(" | ")}`;
      },
      JOIN_TIMEOUT_MS,
    );
  });

  test.afterAll(async () => {
    await app?.stop();
    await peer?.context.close();
    await peerBrowser?.close();
    await server?.close();
  });

  test("Element Call hears the browser build's tone ladder, intact and in order", async () => {
    test.setTimeout(LISTEN_MS + 4 * 60 * 1000);
    // "Published" is announced before the publisher connection carries anything; wait for
    // audio to actually arrive before opening the window.
    let seen = 0;
    await until(
      "audio from the browser build arriving at Element Call",
      async () => {
        const total = (await inboundAudio(peer)).reduce((n, s) => n + s.packetsReceived, 0);
        const flowing = total - seen >= MIN_FLOWING_PACKETS;
        seen = total;
        return flowing ? null : `${total} audio packets received so far`;
      },
      120_000,
    );
    await until(
      "Element Call having the browser build's audio track to listen to",
      async () => {
        const attached = await startProbe(peer);
        return attached >= 1 ? null : `${attached} inbound audio tracks attached`;
      },
      120_000,
    );
    await wait(LISTEN_MS);
    const tracks = await readProbe(peer);
    const ours = tracks
      .map((t) => assess(t.observations, LADDERS.elementium))
      .reduce((a, b) => (a.tonesSeen >= b.tonesSeen ? a : b));
    expect(ours.tonesSeen, describeVerdict(ours)).toBe(LADDERS.elementium.tones.length);
    expect(ours.orderErrors.length, describeVerdict(ours)).toBe(0);
    expect(ours.longestGapMs, describeVerdict(ours)).toBeLessThanOrEqual(MAX_GAP_MS);
  });

  test("Element Call decodes the browser build's camera", async () => {
    test.setTimeout(3 * 60 * 1000);
    const before = await inboundVideo(peer);
    await wait(5_000);
    const after = await inboundVideo(peer);
    const decoded = Math.max(
      0,
      ...after.map((a) => a.framesDecoded - (before.find((b) => b.ssrc === a.ssrc)?.framesDecoded ?? 0)),
    );
    expect(
      decoded,
      `Element Call decoded ${decoded} frames of the browser build's camera in 5 s ` +
        `(${after.length} inbound video streams)`,
    ).toBeGreaterThanOrEqual(MIN_DECODED_FRAMES);
  });

  test("the browser build receives Element Call's audio and video", async () => {
    test.setTimeout(3 * 60 * 1000);
    await until(
      "the browser build subscribing to Element Call",
      async () => {
        const s = await app.control.mediaState();
        return s.participants >= 1 ? null : `${s.participants} remote participants, call ${s.call}`;
      },
      60_000,
    );
    // Counted from the page's own peer connections: what arrived and was decoded, not what
    // the application believes it subscribed to.
    const before = await app.inbound();
    await wait(5_000);
    const after = await app.inbound();
    const grew = (kind: "audio" | "video", field: "packetsReceived" | "framesDecoded") =>
      Math.max(
        0,
        ...after
          .filter((a) => a.kind === kind)
          .map((a) => a[field] - (before.find((b) => b.ssrc === a.ssrc)?.[field] ?? 0)),
      );
    const audio = grew("audio", "packetsReceived");
    const video = grew("video", "framesDecoded");
    const seen = `${after.length} inbound streams; +${audio} audio packets, +${video} video frames decoded in 5 s`;
    expect(audio, seen).toBeGreaterThanOrEqual(MIN_FLOWING_PACKETS);
    expect(video, seen).toBeGreaterThanOrEqual(MIN_DECODED_FRAMES);
  });
});

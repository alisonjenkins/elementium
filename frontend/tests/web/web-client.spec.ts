/**
 * The browser build in an encrypted room with Element Web (T153 US1,
 * specs/009-standalone-3d-rewrite): it signs in, opens the room, sends a message Element Web
 * reads, and decrypts the reply.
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
import { expect, test } from "@playwright/test";
import { randomBytes } from "node:crypto";
import { readFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { freshSessions, startElementWeb, type Credentials } from "../matrixrtc/element-web";
import { openRoom } from "../matrixrtc/audio-probe";
import type { Participant } from "../matrixrtc/element-call";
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

interface Fixture {
  room_id: string;
  participants: Credentials[];
}

let app: WebApp;
let roomId: string;
let peer: Participant;
let server: Awaited<ReturnType<typeof startElementWeb>>;

const wait = (ms: number) => new Promise((r) => setTimeout(r, ms));

/** A body no earlier run can have left in the shared room. */
const unique = (label: string) => `${label} ${randomBytes(4).toString("hex")}`;

/** Wait until `check` of the application's state is null, or fail with its last reading. */
async function untilState(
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

test.describe.serial("the browser build in an encrypted room with Element Web", () => {
  test.skip(
    process.env["ELEMENTIUM_WEB_CLIENT"] !== "1",
    "run with `just test-web-client`: this needs the browser build with test control",
  );

  test.beforeAll(async ({ browser }) => {
    test.setTimeout(5 * 60 * 1000);
    const env = JSON.parse(await readFile(FIXTURE, "utf8")) as Fixture;
    roomId = env.room_id;
    const [, who] = await freshSessions(2);
    if (!who) throw new Error("this needs a participant besides the application");

    server = await startElementWeb();
    peer = await openRoom(await browser.newContext(), server, who, roomId);

    app = await startWebApp();
    const signedIn = await app.control.signIn(HOMESERVER, APP_USER, APP_PASSWORD);
    console.log(`  [web-app] signed in as ${signedIn}`);
    // `open_room` answers "no room" for one the first sync has not listed yet.
    await untilState(
      "the room list showing the room",
      (s) => (s.rooms.some((r) => r.id === roomId) ? null : `sync ${s.sync}, ${s.rooms.length} rooms`),
      DELIVERY_TIMEOUT_MS,
    );
    await app.control.openRoom(roomId);
    console.log("  [web-app] room open");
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

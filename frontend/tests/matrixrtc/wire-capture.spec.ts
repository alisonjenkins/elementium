/**
 * Capture what Element Call puts on the wire for one join, one second join and one leave.
 *
 * Not an assertion suite: it exists to produce the redacted capture that becomes the
 * fixtures for `elementium-matrixrtc` (specs/009 T027). It fails only if the call itself
 * does not happen. The output directory is `ELEMENTIUM_CAPTURE_OUT`, default
 * `target/wire-capture`; nothing is written into the source tree by this test.
 *
 * Which Element Call is captured is whatever Element Web's widget URL serves. Set
 * `ELEMENTIUM_EC_DIST` to a built embedded Element Call to serve that instead of the one
 * bundled with Element Web, and `ELEMENTIUM_EC_VERSION` to record what it is in the output.
 */
import { test, expect } from "@playwright/test";
import { mkdir, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";
import {
  startElementWeb,
  createCallRoom,
  freshSessions,
  type ElementWebServer,
} from "./element-web";
import { openRoom, joinCall, leaveCall } from "./element-call";
import { attachWireCapture } from "./wire-capture";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const REPO = path.resolve(HERE, "../../..");
const OUT = process.env["ELEMENTIUM_CAPTURE_OUT"] ?? path.join(REPO, "target/wire-capture");

let server: ElementWebServer | null = null;

test.beforeAll(async () => {
  server = await startElementWeb();
});

test.afterAll(async () => {
  await server?.close();
  server = null;
});

test("capture a join, a second join and a leave", async ({ browser }) => {
  test.setTimeout(420_000);
  const [a, b] = await freshSessions(2);
  const roomId = await createCallRoom([a!, b!], "wire capture");
  const ctxA = await browser.newContext();
  const ctxB = await browser.newContext();
  try {
    const pa = await openRoom(ctxA, server!, a!, roomId);
    const captureA = await attachWireCapture(pa.page);
    const pb = await openRoom(ctxB, server!, b!, roomId);
    const captureB = await attachWireCapture(pb.page);

    // `attachWireCapture` after `openRoom` misses page load, which is wanted: the call is
    // what is being captured, not Element Web starting. The widget frame appears on the
    // click, after the init script is in place, so it is covered.
    await joinCall(pa);
    await pa.page.waitForTimeout(8_000);
    await joinCall(pb);
    await pb.page.waitForTimeout(12_000);
    await leaveCall(pb).catch((e: unknown) => console.log("LEAVE-FAILED b", String(e).slice(0, 80)));
    await pa.page.waitForTimeout(12_000);
    await leaveCall(pa).catch((e: unknown) => console.log("LEAVE-FAILED a", String(e).slice(0, 80)));
    await pa.page.waitForTimeout(3_000);

    await mkdir(OUT, { recursive: true });
    const meta = {
      element_call_version: process.env["ELEMENTIUM_EC_VERSION"] ?? "bundled-with-element-web",
      captured_at: new Date().toISOString(),
      room: "<room>",
    };
    await writeFile(
      path.join(OUT, "participant-a.json"),
      JSON.stringify({ meta, entries: JSON.parse(captureA.serialize()) as unknown }, null, 2),
    );
    await writeFile(
      path.join(OUT, "participant-b.json"),
      JSON.stringify({ meta, entries: JSON.parse(captureB.serialize()) as unknown }, null, 2),
    );
    expect(captureA.entries().length).toBeGreaterThan(0);
  } finally {
    await ctxA.close();
    await ctxB.close();
  }
});

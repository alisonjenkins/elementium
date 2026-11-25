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
import { attachWireCapture, type WireCapture } from "./wire-capture";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const REPO = path.resolve(HERE, "../../..");
const OUT = process.env["ELEMENTIUM_CAPTURE_OUT"] ?? path.join(REPO, "target/wire-capture");

let server: ElementWebServer | null = null;

/**
 * Wait until the widget has sent a `call.member` state event with content (`joined`) or
 * without (it left).
 *
 * The lobby's controls make `joinCall` return long before the call exists: Element Call 0.29
 * first retries `get_rtc_transports`, which Element Web 1.12 does not implement, for about 30
 * seconds before it falls back to the configured transport. Fixed sleeps after `joinCall`
 * captured the retry loop, not the call.
 */
async function waitForMembership(capture: WireCapture, joined: boolean, timeoutMs: number): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    const seen = capture.entries().some((e) => {
      if (e.kind !== "widget" || e.via !== "send" || e.frame !== "top" || e.direction !== "fromWidget") return false;
      if (e.action !== "send_event") return false;
      const d = e.data as { type?: string; content?: Record<string, unknown> } | undefined;
      if (d?.type !== "org.matrix.msc3401.call.member") return false;
      return joined === (Object.keys(d.content ?? {}).length > 0);
    });
    if (seen) return;
    await new Promise((r) => setTimeout(r, 500));
  }
  throw new Error(`no ${joined ? "join" : "leave"} membership event within ${timeoutMs} ms`);
}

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
    await waitForMembership(captureA, true, 90_000);
    await pa.page.waitForTimeout(5_000);
    await joinCall(pb);
    await waitForMembership(captureB, true, 90_000);
    // Long enough for the first participant to notice the second and send its key.
    await pb.page.waitForTimeout(10_000);
    await leaveCall(pb).catch((e: unknown) => console.log("LEAVE-FAILED b", String(e).slice(0, 80)));
    await pa.page.waitForTimeout(8_000);
    await leaveCall(pa).catch((e: unknown) => console.log("LEAVE-FAILED a", String(e).slice(0, 80)));
    await waitForMembership(captureA, false, 15_000).catch((e: unknown) => console.log(String(e)));
    await pa.page.waitForTimeout(2_000);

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

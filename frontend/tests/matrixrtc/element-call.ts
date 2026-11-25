/**
 * Drive Element Call itself, rather than livekit-client directly.
 *
 * The faults these tests exist for live in Element Call's key handling: it rotates on every
 * leaver, delays adopting its own new key, and distributes over Matrix to-device messages.
 * A test built on livekit-client would supply its own keys on its own schedule and could not
 * reproduce any of that -- it would be testing livekit, which is not where the fault is.
 */
import { expect, type BrowserContext, type Frame, type Page } from "@playwright/test";
import { useSession, type Credentials, type ElementWebServer } from "./element-web";

const HOMESERVER = "http://localhost:8008";

/** One `setKey` message on its way to livekit's E2EE worker. */
export interface KeyEvent {
  at: number;
  participantIdentity: string;
  keyIndex: number;
}

/** Inbound audio as the receiving browser reports it. */
export interface InboundAudio {
  ssrc: number;
  packetsReceived: number;
  totalSamplesReceived: number;
  concealedSamples: number;
  silentConcealedSamples: number;
}

/** Inbound video as the receiving browser reports it. */
export interface InboundVideo {
  ssrc: number;
  /** Pictures the decoder actually produced. The number a person watching sees move. */
  framesDecoded: number;
  /** How many of those were keyframes. A healthy stream's keyframes are a rounding error. */
  keyFramesDecoded: number;
  framesReceived: number;
  framesDropped: number;
  bytesReceived: number;
}

/**
 * Record every `RTCPeerConnection` the page creates, before Element Call can make one.
 *
 * Stats are read from the connections rather than through Element Call's own UI because a
 * participant tile appears as soon as someone is *in* the call, whether or not their audio
 * is arriving -- and the difference between those two is the entire subject here.
 */
async function recordPeerConnections(page: Page): Promise<void> {
  await page.addInitScript(() => {
    const store = window as unknown as { __pcs?: RTCPeerConnection[] };
    store.__pcs = [];
    const Native = window.RTCPeerConnection;
    const Patched = function (this: unknown, ...args: unknown[]) {
      const pc = new (Native as unknown as new (...a: unknown[]) => RTCPeerConnection)(...args);
      store.__pcs!.push(pc);
      return pc;
    } as unknown as typeof RTCPeerConnection;
    Patched.prototype = Native.prototype;
    window.RTCPeerConnection = Patched;
  });
}

/**
 * Get the "Verify this session" prompt out of the way.
 *
 * Every provisioned login is a new device, and once any session has set up cross-signing the
 * others are asked to verify. The prompt is an alert that sits over the room, so the composer
 * never becomes visible and the failure reads as "the room never loaded".
 *
 * Dismissed rather than satisfied: these participants exist to carry media, and verifying
 * them would test Element Web's verification flow. Best-effort -- when the prompt is absent
 * there is nothing to do and nothing to fail.
 */
async function dismissToasts(page: Page): Promise<void> {
  // Raced against the room appearing rather than waited on. Two toasts can show up --
  // "Verify this session" after the initial sync, then "Enable desktop notifications" -- and
  // waiting a fixed period for each cost half a minute per participant on the runs where
  // neither appeared, which is most of them. Three participants of that pushed the call
  // tests past their budget.
  const composer = page.getByRole("textbox", { name: /message|send a message/i }).first();
  const deadline = Date.now() + 120_000;
  while (Date.now() < deadline) {
    if (await composer.isVisible().catch(() => false)) return;
    const button = page.getByRole("button", { name: /^(later|skip|dismiss)$/i }).first();
    if (await button.isVisible().catch(() => false)) {
      await button.click().catch(() => undefined);
    }
    await page.waitForTimeout(500);
  }
}

export interface Participant {
  who: Credentials;
  page: Page;
  context: BrowserContext;
  /** The Element Call widget's frame, once it exists. */
  widget: () => Frame;
}

/** The Element Call widget frame, which is where every call control lives. */
function widgetFrame(page: Page): Frame {
  const frame = page.frames().find((f) => f.url().includes("element-call"));
  if (!frame) throw new Error("the Element Call widget is not loaded");
  return frame;
}

/**
 * Open the room as `who`, in a context of their own.
 *
 * One browser context each: Element Call keys E2EE material per participant and stores
 * sessions per origin, so sharing a context would let participants see each other's
 * internals rather than only what reaches them through the SFU.
 */
export async function openRoom(
  context: BrowserContext,
  server: ElementWebServer,
  who: Credentials,
  roomId: string,
): Promise<Participant> {
  const page = await context.newPage();
  await recordPeerConnections(page);
  await observeKeys(page);
  await useSession(page, who, HOMESERVER);
  console.log(`  [${who.user_id}] loading the room`);
  await page.goto(`${server.origin}/#/room/${roomId}`);
  await dismissToasts(page);
  await page
    .getByRole("textbox", { name: /message|send a message/i })
    .first()
    .waitFor({ timeout: 120_000 });
  return { who, page, context, widget: () => widgetFrame(page) };
}

/**
 * Enter the call and wait until this participant is actually in it.
 *
 * The lobby's "Join call" is not the same event as being in the call: between them the
 * client asks the homeserver for an OpenID token, exchanges it for an SFU token, publishes,
 * and posts its membership. Returning at the click would make every later assertion a race.
 */
export async function joinCall(p: Participant, timeout = 90_000): Promise<void> {
  // Progress is reported because this is slow and multi-step: when it times out, "which of
  // the four waits" is the whole question, and without this the report says only that five
  // minutes passed.
  const step = (s: string) => console.log(`  [${p.who.user_id}] ${s}`);
  step("opening the call");
  await p.page.getByRole("button", { name: "Video call" }).first().click();

  // The widget is created on click, so the frame does not exist until after it.
  await expect
    .poll(() => p.page.frames().some((f) => f.url().includes("element-call")), { timeout })
    .toBe(true);

  // Element Call 0.29 asks for MSC4515/MSC4533 capabilities that Element Web does not grant
  // on its own, and stays on "Loading" until the person approves. Older builds ask for
  // nothing, so a missing dialog is normal.
  await p.page
    .getByRole("dialog")
    .getByRole("button", { name: "Approve", exact: true })
    .click({ timeout: 8_000 })
    .then(() => step("approved the widget's capability request"))
    .catch(() => undefined);

  step("widget loaded; waiting for the lobby");
  const widget = p.widget();
  await widget.getByRole("button", { name: "Join call" }).click({ timeout });
  step("join clicked; waiting to be in the call");
  // "End call" only exists once joined; the lobby has no such control.
  await widget.getByRole("button", { name: /end call|leave/i }).waitFor({ timeout });
  step("in the call");
}

/** Leave the call, as a participant clicking the button would. */
export async function leaveCall(p: Participant): Promise<void> {
  // The call controls hide after a few idle seconds; moving the mouse brings them back.
  const box = await p.page.locator('iframe[src*="element-call"]').first().boundingBox();
  if (box) {
    await p.page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
    await p.page.mouse.move(box.x + box.width / 2 + 40, box.y + box.height - 40, { steps: 5 });
  }
  await p.widget().getByRole("button", { name: /end call|leave/i }).click({ timeout: 30_000 });
}

/**
 * Inbound audio streams this participant is receiving, one per remote publisher.
 *
 * Read across every peer connection the page made, because Element Call uses a separate
 * connection for publishing and subscribing and only one of them carries inbound media.
 */
export async function inboundAudio(p: Participant): Promise<InboundAudio[]> {
  return p.widget().evaluate(async () => {
    const store = window as unknown as { __pcs?: RTCPeerConnection[] };
    const out: InboundAudio[] = [];
    // Recorded so an empty result can be told apart from a lost hook: no connections at all
    // means this frame is not the one Element Call is using, which is a fault in the harness
    // rather than in the call.
    (window as unknown as { __pcCount?: number }).__pcCount = (store.__pcs ?? []).length;
    for (const pc of store.__pcs ?? []) {
      const report = await pc.getStats();
      report.forEach((r: Record<string, unknown>) => {
        if (r["type"] !== "inbound-rtp" || r["kind"] !== "audio") return;
        out.push({
          ssrc: Number(r["ssrc"] ?? 0),
          packetsReceived: Number(r["packetsReceived"] ?? 0),
          totalSamplesReceived: Number(r["totalSamplesReceived"] ?? 0),
          concealedSamples: Number(r["concealedSamples"] ?? 0),
          silentConcealedSamples: Number(r["silentConcealedSamples"] ?? 0),
        });
      });
    }
    return out;
  }) as Promise<InboundAudio[]>;
}

/**
 * Inbound video streams this participant is receiving, one per remote publisher.
 *
 * `framesDecoded` rather than `framesReceived` or `packetsReceived`, because the fault this
 * exists for produced healthy numbers for both: a far end that could decode our keyframes and
 * nothing else showed about twenty frames a minute of picture while every counter on the
 * sending side, and every packet counter on the receiving side, looked exactly like a working
 * call. `keyFramesDecoded` comes with it because the ratio is the actual signal -- a stream
 * where nearly every decoded frame is a keyframe is a stream whose delta frames are being
 * thrown away.
 */
export async function inboundVideo(p: Participant): Promise<InboundVideo[]> {
  return p.widget().evaluate(async () => {
    const store = window as unknown as { __pcs?: RTCPeerConnection[] };
    const out: InboundVideo[] = [];
    for (const pc of store.__pcs ?? []) {
      const report = await pc.getStats();
      report.forEach((r: Record<string, unknown>) => {
        if (r["type"] !== "inbound-rtp" || r["kind"] !== "video") return;
        out.push({
          ssrc: Number(r["ssrc"] ?? 0),
          framesDecoded: Number(r["framesDecoded"] ?? 0),
          keyFramesDecoded: Number(r["keyFramesDecoded"] ?? 0),
          framesReceived: Number(r["framesReceived"] ?? 0),
          framesDropped: Number(r["framesDropped"] ?? 0),
          bytesReceived: Number(r["bytesReceived"] ?? 0),
        });
      });
    }
    return out;
  }) as Promise<InboundVideo[]>;
}

/**
 * Fraction of received audio a receiver may conceal before the stream counts as broken.
 *
 * Not zero: NetEq conceals a little while it sizes its jitter buffer at stream start, which
 * is normal. The same threshold the browser receive-path suite uses, for the same reason --
 * continuous concealment is orders of magnitude above this.
 */
const MAX_CONCEALMENT_RATIO = 0.05;

/**
 * Audio this participant is receiving *and using*, per remote publisher.
 *
 * Packets arriving is not the same as audio being heard, and the difference is the whole
 * subject: a stream whose key never arrived still produces packets, and one whose key is
 * wrong produces samples -- of noise.
 *
 * Silent concealment is subtracted before the comparison. NetEq emits it for a stream that
 * is deliberately absent, such as a muted publisher, and counting that as damage would call
 * a working call broken. What is left is the receiver inventing audio to paper over
 * something it could not use.
 */
export function usable(streams: InboundAudio[]): InboundAudio[] {
  return streams.filter((s) => {
    if (s.totalSamplesReceived === 0) return false;
    const invented = s.concealedSamples - s.silentConcealedSamples;
    return invented / s.totalSamplesReceived < MAX_CONCEALMENT_RATIO;
  });
}

/**
 * Record every encryption key Element Call installs, without recording any key material.
 *
 * The same interception Elementium's own bridge uses -- `Worker.prototype.postMessage` --
 * because livekit constructs its E2EE worker internally and there is no handle to hook more
 * narrowly. Here it is purely observational.
 *
 * This is the instrument the reproduction needs. "1,500 packets and zero samples" says no
 * key ever worked; it cannot say whether a key was never installed, installed for the wrong
 * participant, or installed at an index the sender had already moved past. Those are
 * different faults with different owners, and they are distinguishable only by watching the
 * keys go past.
 *
 * Identity and index only. A `setKey` payload holds key material, and one careless line puts
 * a call's encryption key in a test log.
 */
export async function observeKeys(page: Page): Promise<void> {
  await page.addInitScript(() => {
    const store = window as unknown as { __keyLog?: KeyEvent[] };
    store.__keyLog = [];
    const started = Date.now();
    const original = Worker.prototype.postMessage;
    Worker.prototype.postMessage = function (this: Worker, message: unknown, ...rest: unknown[]) {
      try {
        const msg = message as { kind?: string; data?: Record<string, unknown> };
        if (msg?.kind === "setKey") {
          store.__keyLog!.push({
            at: Date.now() - started,
            participantIdentity: String(msg.data?.["participantIdentity"] ?? "?"),
            keyIndex: Number(msg.data?.["keyIndex"] ?? -1),
          });
        }
      } catch {
        /* observation must never break the call */
      }
      return (original as (this: Worker, m: unknown, ...r: unknown[]) => void).call(
        this,
        message,
        ...rest,
      );
    } as typeof Worker.prototype.postMessage;
  });
}

/** Keys this participant has installed, oldest first. */
export async function keysInstalled(p: Participant): Promise<KeyEvent[]> {
  return p
    .widget()
    .evaluate(() => (window as unknown as { __keyLog?: KeyEvent[] }).__keyLog ?? [])
    .catch(() => []) as Promise<KeyEvent[]>;
}

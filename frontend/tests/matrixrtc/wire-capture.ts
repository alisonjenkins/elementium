/**
 * Record what a MatrixRTC client puts on the wire, with every secret removed before it
 * reaches memory that outlives the page.
 *
 * Why this exists: the native MatrixRTC crate (specs/009, research R3) must send exactly
 * what Element Call sends. Reading its source says what it *can* send; only a capture says
 * what it *does* send. The capture is checked in as fixtures, so the redaction here is the
 * last line of defence for access tokens, OpenID tokens, LiveKit JWTs and call encryption
 * keys.
 *
 * Two vantage points, because Element Call runs as a widget and owns no network connection
 * of its own:
 *  - HTTP: state and delayed-event sends, to-device sends, the OpenID request and the SFU
 *    grant, seen through `page.on("request")` across every frame.
 *  - Widget API: the postMessage traffic between Element Web and the widget. Unlike the
 *    HTTP view, it carries to-device content *before* Olm encryption, which is the only
 *    place the `io.element.call.encryption_keys` shape is visible.
 *
 * Nothing here logs a secret: redaction runs when an entry is recorded, not when it is
 * written out.
 */
import type { Page } from "@playwright/test";

export const PLACEHOLDER = {
  token: "<token>",
  jwt: "<jwt>",
  key: "<key>",
  secret: "<secret>",
  blob: "<blob>",
} as const;

/** Object keys whose string value is a secret, whatever it looks like. */
const SECRET_KEYS = new Set([
  "access_token",
  "refresh_token",
  "token",
  "id_token",
  "jwt",
  "password",
  "authorization",
  "key",
  "k",
  "ciphertext",
  "sender_key",
  "delay_id",
  "login_token",
]);

const JWT = /eyJ[A-Za-z0-9_-]{4,}\.[A-Za-z0-9_-]{4,}\.[A-Za-z0-9_-]*/g;
const MATRIX_TOKEN = /\b(?:syt|syr|mct|mat|mar)_[A-Za-z0-9_-]{10,}/g;
const EVENT_ID = /\$[A-Za-z0-9+/_-]{20,}/g;
const TEST_PASSWORD = /test-password-\d+/g;
const BASE64_STD = /[A-Za-z0-9+/]{20,}={0,2}/g;
// 32, not 20: device-id-laden state keys such as `_@user:host_DEVICE_m.call` form 20+ char runs.
const BASE64_URL = /[A-Za-z0-9_-]{32,}/g;
const QUERY_SECRET = /([?&](?:access_token|token|password)=)[^&#\s]*/g;

/** A long run that looks like random base64: mixed case and a digit, so prose and paths pass. */
function looksRandom(run: string): boolean {
  return /[A-Z]/.test(run) && /[a-z]/.test(run) && /[0-9]/.test(run);
}

/** Every substring of `text` that should not be in a checked-in file. */
export function findSecrets(text: string): string[] {
  const hits: string[] = [];
  for (const re of [JWT, MATRIX_TOKEN, TEST_PASSWORD]) {
    for (const m of text.matchAll(re)) hits.push(m[0]);
  }
  for (const re of [BASE64_STD, BASE64_URL]) {
    for (const m of text.matchAll(re)) if (looksRandom(m[0])) hits.push(m[0]);
  }
  return hits;
}

/**
 * `findSecrets` over a capture, with each url's path split at `/`.
 *
 * Urls are redacted per segment, so a readable path such as `_matrix/client/v3/sendToDevice/m`
 * survives, and run as one string it looks like base64. Scanning segments keeps a token in a
 * url caught and a path not.
 */
export function findCaptureSecrets(entries: readonly WireEntry[]): { text: string; leaks: string[] } {
  const text = JSON.stringify(entries, null, 2);
  const scanned = JSON.stringify(
    entries.map((e) => (e.url === undefined ? e : { ...e, url: e.url.split("/").join(" ") })),
    null,
    2,
  );
  return { text, leaks: findSecrets(scanned) };
}

export interface Redactor {
  value(v: unknown): unknown;
  text(s: string): string;
  url(u: string): string;
}

/**
 * A redactor with its own event-id numbering, so one capture reads consistently
 * (`$EVENT_1` is the same event wherever it appears) without keeping a real id.
 */
export function createRedactor(): Redactor {
  const eventIds = new Map<string, string>();
  const eventId = (id: string): string => {
    let p = eventIds.get(id);
    if (p === undefined) {
      p = `$EVENT_${eventIds.size + 1}`;
      eventIds.set(id, p);
    }
    return p;
  };

  const text = (s: string): string =>
    s
      .replace(QUERY_SECRET, `$1${PLACEHOLDER.token}`)
      .replace(JWT, PLACEHOLDER.jwt)
      .replace(MATRIX_TOKEN, PLACEHOLDER.token)
      .replace(TEST_PASSWORD, PLACEHOLDER.secret)
      .replace(EVENT_ID, (m) => eventId(m))
      .replace(BASE64_STD, (m) => (looksRandom(m) ? PLACEHOLDER.blob : m))
      .replace(BASE64_URL, (m) => (looksRandom(m) ? PLACEHOLDER.blob : m));

  const value = (v: unknown): unknown => {
    if (typeof v === "string") return text(v);
    if (Array.isArray(v)) return v.map(value);
    if (v !== null && typeof v === "object") {
      const out: Record<string, unknown> = {};
      for (const [k, x] of Object.entries(v)) {
        if (SECRET_KEYS.has(k.toLowerCase()) && typeof x === "string") {
          out[k] = k === "jwt" ? PLACEHOLDER.jwt : k === "key" || k === "k" ? PLACEHOLDER.key : PLACEHOLDER.token;
        } else if (k.toLowerCase() === "ciphertext") {
          // An Olm ciphertext is an object keyed by recipient identity keys.
          out[k] = PLACEHOLDER.blob;
        } else {
          out[text(k)] = value(x);
        }
      }
      return out;
    }
    return v;
  };

  // Percent-decoded first: encoded `%40`/`%3A` glue ids into long runs that the base64 rule
  // then mistakes for a secret, turning a readable state key into `<blob>`.
  const url = (u: string): string => {
    let decoded = u;
    try {
      decoded = decodeURIComponent(u);
    } catch {
      /* malformed escape: redact the raw text instead */
    }
    // Per path segment: the base64 rules match `/`, so over a whole path they swallow a
    // run such as `_matrix/client/v3/sendToDevice/m` and leave `<blob>.room.encrypted`.
    return decoded.split("/").map(text).join("/");
  };

  return { value, text, url };
}

export interface WireEntry {
  /** Milliseconds since capture started. */
  at: number;
  kind: "http" | "widget";
  /** Which frame saw it: the Element Web page or the Element Call widget. */
  frame?: "top" | "widget";
  method?: string;
  url?: string;
  status?: number;
  /** Which end reported a widget API message: the sender wrapping `postMessage`, or the receiver. */
  via?: "send" | "recv";
  /** Widget API direction. */
  direction?: "toWidget" | "fromWidget";
  action?: string;
  requestBody?: unknown;
  responseBody?: unknown;
  data?: unknown;
  /** A reply carries its result here rather than in `data`. */
  response?: unknown;
}

/** HTTP paths worth recording; everything else (sync, media, keys/query) is noise here. */
const INTERESTING_URL =
  /\/state\/|\/sendToDevice\/|\/send\/|\/openid\/request_token|\/sfu\/|\/get_token|\/rtc\/|\/delayed_events|org\.matrix\.msc4140|msc4195|\.well-known\/matrix|\/_matrix\/client\/unstable\/org\.matrix\.msc4143/;

function parseBody(raw: string | null | undefined): unknown {
  if (raw === null || raw === undefined || raw === "") return undefined;
  try {
    return JSON.parse(raw) as unknown;
  } catch {
    return raw;
  }
}

export interface WireCapture {
  entries(): WireEntry[];
  /** The capture as JSON text, ready for a file; throws if any secret survived. */
  serialize(): string;
}

/**
 * Start recording `page`. Call before navigating; the hooks are installed as init scripts.
 */
export async function attachWireCapture(page: Page): Promise<WireCapture> {
  const redact = createRedactor();
  const entries: WireEntry[] = [];
  const started = Date.now();

  page.on("response", (res) => {
    const req = res.request();
    if (!INTERESTING_URL.test(req.url())) return;
    void (async () => {
      let responseBody: unknown;
      try {
        responseBody = redact.value(parseBody(await res.text()));
      } catch {
        responseBody = undefined;
      }
      const frame = req.frame() === page.mainFrame() ? "top" : "widget";
      entries.push({
        at: Date.now() - started,
        kind: "http",
        frame,
        method: req.method(),
        url: redact.url(req.url()),
        status: res.status(),
        requestBody: redact.value(parseBody(req.postData())),
        responseBody,
      });
    })();
  });

  await page.exposeBinding("__wireCapture", (_src, raw: unknown) => {
    const m = raw as { via: "send" | "recv"; direction: "toWidget" | "fromWidget"; frame: "top" | "widget"; msg: { action?: unknown; data?: unknown; response?: unknown } };
    const action = typeof m.msg.action === "string" ? m.msg.action : "?";
    entries.push({
      at: Date.now() - started,
      kind: "widget",
      frame: m.frame,
      via: m.via,
      direction: m.direction,
      action,
      data: redact.value(m.msg.data),
      ...(m.msg.response === undefined ? {} : { response: redact.value(m.msg.response) }),
    });
  });

  // Both ends of every widget API message, in both frames: a `message` listener for what
  // arrives, and wrapped `postMessage` (what matrix-widget-api's PostmessageTransport calls,
  // plus `MessagePort`) for what is sent.
  // `via` says which end reported it, so a message seen by one end and not the other shows.
  const hook = () => {
    const w = window as unknown as { __wireHooked?: boolean; __wireCapture?: (r: unknown) => void };
    if (w.__wireHooked) return;
    w.__wireHooked = true;
    const frame = window.top === window ? "top" : "widget";
    const report = (via: string, msg: unknown): void => {
      try {
        const m = msg as { api?: unknown } | null;
        if (m === null || typeof m !== "object" || typeof m.api !== "string") return;
        w.__wireCapture?.({ via, direction: m.api === "toWidget" ? "toWidget" : "fromWidget", frame, msg });
      } catch {
        /* observation must never break the call */
      }
    };
    window.addEventListener("message", (ev: MessageEvent) => report("recv", ev.data));
    // `window.postMessage` is an own property of each window in Chromium, so wrapping
    // `Window.prototype` would miss it; the instance is wrapped instead. A frame's outgoing
    // calls go through the *receiving* window's function, and both frames run this script, so
    // each direction is wrapped in the realm that owns the function called.
    const wrap = (target: { postMessage: unknown }): void => {
      const original = target.postMessage as (this: unknown, ...a: unknown[]) => void;
      target.postMessage = function (this: unknown, ...args: unknown[]) {
        report("send", args[0]);
        return original.apply(this, args);
      };
    };
    wrap(window as unknown as { postMessage: unknown });
    wrap(MessagePort.prototype as unknown as { postMessage: unknown });
  };
  // Future documents get it as an init script; frames already loaded get it directly, so
  // attaching after the page has loaded still sees the top frame's `fromWidget` traffic.
  await page.addInitScript(hook);
  for (const f of page.frames()) await f.evaluate(hook).catch(() => undefined);

  return {
    entries: () => entries,
    serialize: () => {
      const { text, leaks } = findCaptureSecrets(entries);
      if (leaks.length > 0) {
        // Where and how long, never the value: the message ends up in test output.
        const where = leaks.map((l) => {
          const at = text.indexOf(l);
          return `${text.slice(Math.max(0, at - 40), at).replace(/\s+/g, " ")}<${l.length} chars>`;
        });
        throw new Error(`wire capture still holds ${leaks.length} secret-looking value(s):\n${where.join("\n")}`);
      }
      return text;
    },
  };
}

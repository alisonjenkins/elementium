/**
 * Run the browser build of the application (`just web-build-test`, in `target/web`) as a
 * participant, and drive it over its test control page function.
 *
 * The build reads `?test_control_token=<t>` and exposes `window.__photonTestControl(line)`,
 * which answers the same one-line JSON commands as the desktop's socket. So the commands
 * themselves are `elementium-app.ts`'s; only the transport is here.
 */
import { chromium, type Browser, type Page } from "@playwright/test";
import { randomBytes } from "node:crypto";
import { existsSync, readdirSync } from "node:fs";
import { readFile } from "node:fs/promises";
import http from "node:http";
import type { AddressInfo } from "node:net";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { testControlOver, type TestControl } from "../matrixrtc/elementium-app";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const REPO = path.resolve(HERE, "../../..");
const BUILD = path.join(REPO, "target/web");

/** How long the page has to load the wasm and expose its control function. */
const START_TIMEOUT_MS = 60_000;
/** The application gives up on a waiting command after 30 s; allow it a little longer. */
const REPLY_TIMEOUT_MS = 35_000;

const TYPES: Record<string, string> = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript",
  ".wasm": "application/wasm",
  ".json": "application/json",
  ".ttf": "font/ttf",
  ".otf": "font/otf",
};

export interface WebApp {
  control: TestControl;
  page: Page;
  /** Inbound RTP streams across every peer connection the page has made. */
  inbound: () => Promise<InboundStream[]>;
  /** Console errors and uncaught exceptions so far, for a failure message. */
  errors: string[];
  stop: () => Promise<void>;
}

/** One `inbound-rtp` entry of the page's own peer connections. */
export interface InboundStream {
  kind: "audio" | "video";
  ssrc: number;
  packetsReceived: number;
  /** Video only; 0 for audio. */
  framesDecoded: number;
}

/** Serve `target/web` on a free loopback port. */
async function serveBuild(): Promise<http.Server> {
  if (!existsSync(path.join(BUILD, "index.html"))) {
    throw new Error(`no browser build at ${BUILD}: run \`just web-build-test\` first`);
  }
  const server = http.createServer((req, res) => {
    const url = new URL(req.url ?? "/", "http://localhost");
    const rel = url.pathname === "/" ? "index.html" : decodeURIComponent(url.pathname.slice(1));
    const file = path.resolve(BUILD, rel);
    // Nothing outside the build directory, however the path is spelled.
    if (!file.startsWith(`${BUILD}${path.sep}`)) {
      res.writeHead(403).end();
      return;
    }
    readFile(file).then(
      (body) => {
        res.writeHead(200, {
          "Content-Type": TYPES[path.extname(file)] ?? "application/octet-stream",
        });
        res.end(body);
      },
      () => res.writeHead(404).end(),
    );
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  return server;
}

/** The same Chromium `playwright.config.ts` uses, found the same way. */
function chromiumPath(): string | undefined {
  const explicit = process.env["ELEMENTIUM_CHROMIUM"];
  if (explicit) return explicit;
  const root = process.env["PLAYWRIGHT_BROWSERS_PATH"];
  if (!root) return undefined;
  const dir = readdirSync(root)
    .filter((d) => d.startsWith("chromium-"))
    .sort()
    .pop();
  return dir ? `${root}/${dir}/chrome-linux64/chrome` : undefined;
}

/**
 * Chromium with WebGPU, and a fake camera and a file for a microphone.
 *
 * The build renders with WebGPU only. Headless Chromium has it behind the unsafe flag on
 * Vulkan; without these the page stops at adapter selection and never exposes its control.
 */
async function launchBrowser(wavPath: string | undefined): Promise<Browser> {
  return chromium.launch({
    executablePath: chromiumPath(),
    args: [
      "--no-sandbox",
      "--enable-unsafe-webgpu",
      "--enable-features=Vulkan,WebGPU",
      "--use-angle=vulkan",
      "--ignore-gpu-blocklist",
      "--use-fake-ui-for-media-stream",
      "--use-fake-device-for-media-stream",
      // The build falls back to insertable streams where RTCRtpScriptTransform is missing.
      "--enable-blink-features=RTCInsertableStreams",
      ...(wavPath ? [`--use-file-for-fake-audio-capture=${wavPath}`] : []),
      "--mute-audio",
    ],
  });
}

/**
 * Start the browser build in a Chromium of its own, with a fresh profile.
 *
 * A fresh profile each time: the store is IndexedDB under the page's origin, and a store
 * left by an earlier run under another passphrase fails sign-in with `aead::Error`.
 */
export async function startWebApp(options: { wavPath?: string } = {}): Promise<WebApp> {
  const server = await serveBuild();
  const browser = await launchBrowser(options.wavPath);
  const errors: string[] = [];
  try {
    const page = await browser.newPage({ viewport: { width: 1280, height: 800 } });
    page.on("console", (m) => {
      if (m.type() === "error") errors.push(m.text().slice(0, 300));
    });
    page.on("pageerror", (e) => errors.push(`uncaught: ${e.message.slice(0, 300)}`));
    // The application's media is its own business; recording its connections is the only
    // way to see from outside what it actually received.
    await page.addInitScript(() => {
      const store = window as unknown as { __pcs?: RTCPeerConnection[] };
      store.__pcs = [];
      const Native = window.RTCPeerConnection;
      window.RTCPeerConnection = class extends Native {
        constructor(config?: RTCConfiguration) {
          super(config);
          store.__pcs!.push(this);
        }
      } as typeof RTCPeerConnection;
    });

    // Per run, and never printed: the token is the only lock on the page's account.
    const token = randomBytes(16).toString("hex");
    const passphrase = randomBytes(16).toString("hex");
    const { port } = server.address() as AddressInfo;
    await page.goto(
      `http://127.0.0.1:${port}/?test_control_token=${token}&test_secret_passphrase=${passphrase}`,
    );
    await page
      .waitForFunction(() => typeof window.__photonTestControl === "function", undefined, {
        timeout: START_TIMEOUT_MS,
      })
      .catch((cause: unknown) => {
        throw new Error(
          `the page never exposed its test control (is this a \`just web-build-test\` build?). ` +
            `Errors so far:\n${errors.slice(-10).join("\n")}`,
          { cause },
        );
      });

    const control = testControlOver(
      async (line, command) => {
        let timer: NodeJS.Timeout | undefined;
        const late = new Promise<never>((_, reject) => {
          timer = setTimeout(
            () => reject(new Error(`test control did not answer "${command}" in time`)),
            REPLY_TIMEOUT_MS,
          );
        });
        try {
          return await Promise.race([
            page.evaluate((l) => window.__photonTestControl!(l), line),
            late,
          ]);
        } finally {
          clearTimeout(timer);
        }
      },
      token,
      () => undefined,
    );
    const inbound = () =>
      page.evaluate(async () => {
        const store = window as unknown as { __pcs?: RTCPeerConnection[] };
        const out: InboundStream[] = [];
        for (const pc of store.__pcs ?? []) {
          (await pc.getStats()).forEach((r: Record<string, unknown>) => {
            if (r["type"] !== "inbound-rtp") return;
            out.push({
              kind: r["kind"] === "video" ? "video" : "audio",
              ssrc: Number(r["ssrc"] ?? 0),
              packetsReceived: Number(r["packetsReceived"] ?? 0),
              framesDecoded: Number(r["framesDecoded"] ?? 0),
            });
          });
        }
        return out;
      });
    return {
      control,
      page,
      inbound,
      errors,
      stop: async () => {
        await browser.close();
        await new Promise<void>((resolve) => server.close(() => resolve()));
      },
    };
  } catch (error) {
    await browser.close();
    server.close();
    throw error;
  }
}

declare global {
  interface Window {
    /** Present only in a `test-control` build opened with a token. */
    __photonTestControl?: (line: string) => Promise<string>;
  }
}

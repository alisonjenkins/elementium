/**
 * Run the new desktop application (the Bevy binary, `crates/elementium-app`) as a call
 * participant, on a virtual display, and drive it over its test control socket.
 *
 * `elementium-app.ts` drives the old Tauri application through `just app-join`; this does
 * not share its launch, because nothing about it carries over: a different binary, a socket
 * in place of an autojoin injection, and no webview.
 *
 * # What keeps this off the machine's hardware
 *
 * The application is started with `ELEMENTIUM_TEST_SYNTHETIC_MEDIA=1` (honoured only by a
 * build with the `test-control` feature): its camera is a generated picture and its
 * microphone must be the WAV named by `ELEMENTIUM_FAKE_MIC`. On top of that the process gets a
 * private `XDG_RUNTIME_DIR`, so it cannot reach this session's PipeWire or PulseAudio sockets,
 * and no Wayland variables, so its window opens on Xvfb and nowhere else. The launcher then
 * *checks*: `openDeviceHandles` lists any `/dev/video*` or ALSA capture device the process
 * holds, and the spec fails if there is one.
 *
 * # Nothing here prints a raw log line
 *
 * Same rule as `elementium-app.ts`: lines are parsed and only the target, the message and
 * numeric or boolean fields are rendered. A string field is dropped even when harmless.
 */
import { spawn, type ChildProcess } from "node:child_process";
import { randomBytes } from "node:crypto";
import { createWriteStream, mkdirSync, mkdtempSync, readdirSync, readFileSync, readlinkSync, rmSync } from "node:fs";
import { open, stat } from "node:fs/promises";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { connectTestControl, type AppEvent, type TestControl } from "./elementium-app";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const REPO = path.resolve(HERE, "../../..");

/** Where `cargo build -p elementium-app --features test-control` leaves the binary. */
export const NATIVE_BINARY = path.join(REPO, "target/debug/elementium-app");

/** The application's product id: its data directory name (`elementium-types` `product`). */
const DATA_DIR_NAME = "com.alisonjenkins.photon";

/** A string that must never reach a report, whatever field it is in. */
const SECRET = /syt_|access_token|accessToken|password|passphrase|^\s*[aomcs]=/i;

export interface NativeApp {
  events: AppEvent[];
  latest: (match: (e: AppEvent) => boolean) => AppEvent | undefined;
  waitFor: (
    what: string,
    match: (e: AppEvent) => boolean,
    timeoutMs: number,
  ) => Promise<AppEvent>;
  /** A redacted tail of the log, for a failure message. */
  tail: (count: number) => string[];
  /** The last non-log lines the process printed (panics, loader errors), redacted. */
  output: (count: number) => string[];
  control: TestControl;
  /** Where this run's redacted log is being written. */
  logPath: string;
  /** Cameras and capture (microphone) devices the application holds open now. Empty means none. */
  openDeviceHandles: () => string[];
  stop: () => Promise<void>;
}

function redacted(e: AppEvent): string {
  const safe = Object.entries(e.fields)
    .filter(([, v]) => typeof v === "number" || typeof v === "boolean")
    .map(([k, v]) => `${k}=${String(v)}`)
    .join(" ");
  return `${(e.at / 1000).toFixed(1)}s ${e.level} ${e.target} ${e.message}${safe ? ` ${safe}` : ""}`;
}

async function freePort(): Promise<number> {
  return new Promise((resolve, reject) => {
    const server = net.createServer();
    server.once("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const address = server.address();
      const port = typeof address === "object" && address ? address.port : 0;
      server.close(() => resolve(port));
    });
  });
}

/** Process ids whose executable is `NATIVE_BINARY` and whose environment holds `marker`. */
function applicationPids(marker: string): number[] {
  const out: number[] = [];
  for (const entry of readdirSync("/proc")) {
    if (!/^\d+$/.test(entry)) continue;
    try {
      if (readlinkSync(`/proc/${entry}/exe`) !== NATIVE_BINARY) continue;
      if (readFileSync(`/proc/${entry}/environ`, "latin1").includes(marker)) out.push(Number(entry));
    } catch {
      /* gone, or not ours to read */
    }
  }
  return out;
}

export interface StartOptions {
  /** Extra environment for the application, e.g. `ELEMENTIUM_FAKE_MIC`. */
  env: Record<string, string>;
}

export async function startNativeApp(options: StartOptions): Promise<NativeApp> {
  const started = Date.now();
  const token = randomBytes(16).toString("hex");
  const port = await freePort();

  // Wiped each run: a profile keeps a crypto store, and a new device against an old store is
  // a client the homeserver has keys for that it can no longer use.
  const profile = path.join(REPO, "target/native-app-profile");
  rmSync(profile, { recursive: true, force: true });
  for (const dir of ["data", "config", "cache"]) mkdirSync(path.join(profile, dir), { recursive: true });
  // Short, because a unix socket path under it must stay under 108 bytes.
  const runtime = mkdtempSync(path.join(os.tmpdir(), "elmt-rt-"));

  const logDir = path.join(REPO, "target/app-logs");
  mkdirSync(logDir, { recursive: true });
  const logPath = path.join(logDir, `native-app-${started}-${process.pid}.log`);
  const log = createWriteStream(logPath, { flags: "a" });
  const record = (line: string) => {
    if (!log.writableEnded && !SECRET.test(line)) log.write(`${line}\n`);
  };

  const events: AppEvent[] = [];
  const other: string[] = [];
  const consumeStream = (chunk: Buffer) => {
    for (const line of chunk.toString("utf8").split("\n")) {
      if (line.trim() === "" || SECRET.test(line)) continue;
      // Stderr carries the same events as the log file, in a plain format: those lines are
      // dropped. What is kept is what is not an event -- a panic, a loader error -- as context
      // for a failure to *start*.
      if (/^\s*(\x1b\[[0-9;]*m)?\d{4}-\d\d-\d\dT/.test(line)) continue;
      other.push(line.trimEnd().slice(0, 300));
      if (other.length > 200) other.shift();
    }
  };

  const appEnv: Record<string, string> = {
    ELEMENTIUM_TEST_CONTROL_ADDR: `127.0.0.1:${port}`,
    ELEMENTIUM_TEST_CONTROL_TOKEN: token,
    ELEMENTIUM_TEST_SECRET_PASSPHRASE: randomBytes(12).toString("hex"),
    ELEMENTIUM_TEST_SYNTHETIC_MEDIA: "1",
    XDG_DATA_HOME: path.join(profile, "data"),
    XDG_CONFIG_HOME: path.join(profile, "config"),
    XDG_CACHE_HOME: path.join(profile, "cache"),
    XDG_RUNTIME_DIR: runtime,
    XDG_SESSION_TYPE: "x11",
    // A dead bus, so the keyring falls back to its file and nothing reaches a desktop service.
    DBUS_SESSION_BUS_ADDRESS: "unix:path=/nonexistent",
    // Xvfb has no DRI3, so a hardware Vulkan driver cannot present to it; lavapipe (software
    // Vulkan) can, and keeps the real GPU out of it. NixOS puts the driver files here.
    VK_DRIVER_FILES:
      process.env["ELEMENTIUM_VULKAN_ICD"] ?? "/run/opengl-driver/share/vulkan/icd.d/lvp_icd.x86_64.json",
    VK_LOADER_LAYERS_DISABLE: "~implicit~",
    RUST_LOG: "info,wgpu=warn,naga=warn,elementium_webrtc=debug",
    ...options.env,
  };
  const envArgs = [
    // Removed, not blanked: an empty WAYLAND_DISPLAY still counts as "set" to some clients.
    "-u", "WAYLAND_DISPLAY", "-u", "WAYLAND_SOCKET", "-u", "PULSE_SERVER", "-u", "PIPEWIRE_REMOTE",
    ...Object.entries(appEnv).map(([k, v]) => `${k}=${v}`),
  ];

  // `xvfb-run` the way the justfile gets it; its display is private to this process tree.
  const child: ChildProcess = spawn(
    "nix",
    [
      "shell", "nixpkgs#xvfb-run", "--command",
      "xvfb-run", "-a", "-s", "-screen 0 1280x800x24",
      "env", ...envArgs, NATIVE_BINARY,
    ],
    { cwd: REPO, detached: true, stdio: ["ignore", "pipe", "pipe"], env: process.env },
  );
  child.stdout?.on("data", consumeStream);
  child.stderr?.on("data", consumeStream);
  console.log(`  [native-app] log: ${logPath}`);

  // The JSON log file is the event source: stderr's format is for people.
  const appLog = path.join(profile, "data", DATA_DIR_NAME, "logs", "elementium.log");
  let offset = 0;
  let pending = "";
  let polling = true;
  const poll = async () => {
    while (polling) {
      try {
        const size = (await stat(appLog)).size;
        if (size > offset) {
          const handle = await open(appLog, "r");
          const buffer = Buffer.alloc(size - offset);
          await handle.read(buffer, 0, buffer.length, offset);
          await handle.close();
          offset = size;
          pending += buffer.toString("utf8");
          const lines = pending.split("\n");
          pending = lines.pop() ?? "";
          for (const line of lines) {
            try {
              const parsed = JSON.parse(line) as {
                level?: string;
                target?: string;
                fields?: Record<string, unknown>;
              };
              const { message, ...rest } = parsed.fields ?? {};
              const event: AppEvent = {
                at: Date.now() - started,
                level: String(parsed.level ?? "?"),
                target: String(parsed.target ?? "?"),
                message: String(message ?? ""),
                fields: rest,
              };
              events.push(event);
              record(redacted(event));
            } catch {
              /* a partial or non-event line is not worth failing over */
            }
          }
        }
      } catch {
        /* the file does not exist yet */
      }
      await new Promise((r) => setTimeout(r, 250));
    }
  };
  void poll();

  const latest = (match: (e: AppEvent) => boolean) => {
    for (let i = events.length - 1; i >= 0; i--) {
      const e = events[i];
      if (e && match(e)) return e;
    }
    return undefined;
  };
  const tail = (count: number) => events.slice(-count).map(redacted);

  const app: NativeApp = {
    events,
    latest,
    tail,
    output: (count) => other.slice(-count),
    logPath,
    // Filled in once the control socket is up.
    control: undefined as unknown as TestControl,
    openDeviceHandles: () => {
      const held: string[] = [];
      for (const pid of applicationPids(token)) {
        let fds: string[] = [];
        try {
          fds = readdirSync(`/proc/${pid}/fd`);
        } catch {
          continue;
        }
        for (const fd of fds) {
          try {
            const target = readlinkSync(`/proc/${pid}/fd/${fd}`);
            if (/^\/dev\/video|^\/dev\/snd\/pcmC\d+D\d+c$/.test(target)) held.push(target);
          } catch {
            /* closed meanwhile */
          }
        }
      }
      return held;
    },
    waitFor: async (what, match, timeoutMs) => {
      const deadline = Date.now() + timeoutMs;
      while (Date.now() < deadline) {
        const found = latest(match);
        if (found) return found;
        if (child.exitCode !== null) {
          throw new Error(
            `the application exited (code ${child.exitCode}) before ${what}.\n` +
              `${tail(10).join("\n")}\nlast of its output:\n${app.output(25).join("\n")}`,
          );
        }
        await new Promise((r) => setTimeout(r, 250));
      }
      throw new Error(
        `the application never reported ${what} within ${timeoutMs}ms ` +
          `(${events.length} events). Last events:\n${tail(20).join("\n")}\n` +
          `last of its output:\n${app.output(15).join("\n")}`,
      );
    },
    stop: async () => {
      polling = false;
      app.control?.close();
      if (child.pid !== undefined && child.exitCode === null) {
        try {
          process.kill(-child.pid, "SIGTERM");
        } catch {
          /* already gone */
        }
        const deadline = Date.now() + 10_000;
        while (child.exitCode === null && Date.now() < deadline) {
          await new Promise((r) => setTimeout(r, 200));
        }
        try {
          process.kill(-child.pid, "SIGKILL");
        } catch {
          /* already gone */
        }
      }
      log.end();
      rmSync(runtime, { recursive: true, force: true });
    },
  };

  // The socket is the readiness signal: it listens only once the app is up.
  const deadline = Date.now() + 180_000;
  for (;;) {
    try {
      app.control = await connectTestControl({ port, token });
      break;
    } catch {
      if (child.exitCode !== null || Date.now() > deadline) {
        const why = child.exitCode !== null ? `exited (code ${child.exitCode})` : "never listened";
        await app.stop();
        throw new Error(
          `the application ${why} before its test control socket came up.\n` +
            `${tail(10).join("\n")}\nlast of its output:\n${app.output(25).join("\n")}`,
        );
      }
      await new Promise((r) => setTimeout(r, 500));
    }
  }
  return app;
}

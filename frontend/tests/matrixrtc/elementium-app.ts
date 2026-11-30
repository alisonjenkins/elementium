/**
 * The pieces of the desktop application's harness that every launcher shares: the shape of a
 * parsed log event, and a client for the test control socket. `native-app.ts` starts the
 * application itself.
 */
import net from "node:net";

/** One `tracing` event, as the application's JSON log layer writes it. */
export interface AppEvent {
  /** Milliseconds since the application was started, so rates can be measured. */
  at: number;
  level: string;
  target: string;
  message: string;
  fields: Record<string, unknown>;
}

export interface ElementiumApp {
  /** Every event so far, oldest first. */
  events: AppEvent[];
  /** The most recent event matching `match`, or `undefined`. */
  latest: (match: (e: AppEvent) => boolean) => AppEvent | undefined;
  /**
   * Wait for an event matching `match`, or fail saying what was never seen.
   *
   * `failOn` names events that mean the wait can only end in the timeout -- the application
   * has already reported that the thing being waited for will not happen. Without it a test
   * spends its whole deadline on a question that was answered in the first half-minute.
   */
  waitFor: (
    what: string,
    match: (e: AppEvent) => boolean,
    timeoutMs: number,
    failOn?: (e: AppEvent) => boolean,
  ) => Promise<AppEvent>;
  /** A redacted tail, for a failure message. Numbers and booleans only: a string field can carry a token or SDP. */
  tail: (count: number) => string[];
  /**
   * A redacted tail of everything else the launch printed.
   *
   * Elementium failing to *start* -- a build error, a missing fixture, a homeserver that
   * answered 502 -- says so on the same stream as `just`'s own output and never reaches the
   * JSON log at all. Without this the report for the most common failure of the whole test
   * was "no log events seen", which names nothing.
   */
  output: (count: number) => string[];
  /**
   * Where this run's redacted log is being written, for a reader to open afterwards.
   *
   * A failing run prints a tail; a passing one used to print nothing and keep everything in
   * memory, so questions asked after the fact -- did every forwarder stop, did the peer
   * connection count balance, what did the census say -- could only be answered by running
   * the whole call again. Same redaction as `tail`: numeric and boolean fields only.
   */
  logPath: string;
  stop: () => Promise<void>;
}

/** Numeric field `name` on `e`, or `undefined` if it is absent or not a number. */
export function num(e: AppEvent | undefined, name: string): number | undefined {
  const v = e?.fields[name];
  return typeof v === "number" ? v : undefined;
}

/** What the `media_state` command replies with (`MediaSnapshot` in test_control.rs). */
export interface MediaState {
  /** The call is connected to the SFU. */
  joined: boolean;
  /** `Idle`, `Joining`, `Connected`, `Reconnecting`, `Failed` or `Leaving`. */
  call: string;
  roomId: string | null;
  /** Why the call failed, when it did. */
  error: string | null;
  microphone: "published" | "muted";
  camera: "published" | "muted";
  /** `published` while a screen share is capturing and sending. */
  screen: "published" | "muted";
  /** Remote participants whose tracks are subscribed. */
  participants: number;
}

/** One message of the open room's timeline (`TimelineEntry` in test_control.rs). */
export interface TimelineEntry {
  /** Absent for a local echo the server has not accepted yet. */
  event_id?: string;
  sender: string;
  body: string;
  /** `plain`, `decrypted` or `utd` (unable to decrypt). */
  decryption: "plain" | "decrypted" | "utd";
}

/**
 * The part of a `state` reply the tests read (`StateSnapshot` in test_control.rs), in the
 * application's own field names.
 */
export interface AppState {
  signed_in: boolean;
  user_id: string | null;
  auth: string;
  /** The room list: `not_started`, `loading`, `ready` or `error`. */
  sync: string;
  rooms: { id: string; name: string; unread: number }[];
  open_room: string | null;
  open_state: string;
  open_error: string | null;
  timeline: TimelineEntry[];
}

/** The raw shape of a `media_state` reply, as the application writes it. */
interface MediaStateReply {
  joined: boolean;
  call: string;
  room_id: string | null;
  error: string | null;
  microphone: "published" | "muted";
  camera: "published" | "muted";
  screen: "published" | "muted";
  participants: number;
}

/**
 * A client for the application's test control socket (`test_control.rs`, built with the
 * `test-control` feature): one JSON object per line, one reply line per request.
 *
 * The token goes on every request and is never
 * printed, including in an error.
 */
export interface TestControl {
  /** Sign in with a password; resolves with the account's Matrix id. The password is never logged. */
  signIn: (homeserver: string, user: string, password: string) => Promise<string>;
  /** Open `roomId` in the timeline; resolves once the room is open. */
  openRoom: (roomId: string) => Promise<void>;
  /** Send `body` to the open room `roomId`; resolves once the client accepted it. */
  sendText: (roomId: string, body: string) => Promise<void>;
  /** The account, room list and open room's timeline now. */
  state: () => Promise<AppState>;
  /** Join the call in `roomId`; resolves once the application reports it connected. */
  join: (roomId: string) => Promise<void>;
  /** Leave the current call; resolves once it has ended. */
  leave: () => Promise<void>;
  /**
   * Start sharing the screen; resolves once the share is published. The application must be
   * running with synthetic media, so the "screen" is a generated picture and no portal opens.
   */
  startScreenShare: () => Promise<void>;
  /** Stop the screen share; resolves once it is unpublished. */
  stopScreenShare: () => Promise<void>;
  /** The call and media state now. */
  mediaState: () => Promise<MediaState>;
  close: () => void;
}

/** The application gives up on a waiting command after 30 s; allow it a little longer. */
const CONTROL_REPLY_TIMEOUT_MS = 35_000;

/**
 * Connect to the test control socket at `host:port`, authorising with `token`.
 *
 * Requests are answered in order on one connection, so calls are queued rather than sent
 * together: two joins in flight would be two replies to match up by position.
 */
export async function connectTestControl(options: {
  host?: string;
  port: number;
  token: string;
}): Promise<TestControl> {
  const socket = net.connect({ host: options.host ?? "127.0.0.1", port: options.port });
  await new Promise<void>((resolve, reject) => {
    socket.once("connect", resolve);
    socket.once("error", reject);
  });

  let buffered = "";
  const lines: string[] = [];
  let waiter: (() => void) | undefined;
  let closed = false;
  socket.setEncoding("utf8");
  socket.on("data", (chunk: string) => {
    buffered += chunk;
    const parts = buffered.split("\n");
    buffered = parts.pop() ?? "";
    lines.push(...parts.filter((l) => l !== ""));
    waiter?.();
  });
  socket.on("close", () => {
    closed = true;
    waiter?.();
  });
  socket.on("error", () => {
    closed = true;
    waiter?.();
  });

  const nextLine = async (command: string): Promise<string> => {
    const deadline = Date.now() + CONTROL_REPLY_TIMEOUT_MS;
    for (;;) {
      const line = lines.shift();
      if (line !== undefined) return line;
      if (closed) throw new Error(`test control closed the connection during "${command}"`);
      const remaining = deadline - Date.now();
      if (remaining <= 0) throw new Error(`test control did not answer "${command}" in time`);
      await new Promise<void>((resolve) => {
        const timer = setTimeout(resolve, remaining);
        waiter = () => {
          clearTimeout(timer);
          resolve();
        };
      });
      waiter = undefined;
    }
  };

  return testControlOver(
    async (line, command) => {
      socket.write(`${line}\n`);
      return nextLine(command);
    },
    options.token,
    () => socket.destroy(),
  );
}

/**
 * Send one request line and resolve with its reply line; `command` names it in errors.
 *
 * The socket and the browser page function both answer one line per line, so the commands
 * are written once, over this.
 */
export type ControlTransport = (line: string, command: string) => Promise<string>;

/**
 * The test control commands over `send`, authorising with `token`.
 *
 * Requests are queued, never sent together: the socket answers in order on one connection,
 * and two joins in flight would be two replies to match up by position.
 */
export function testControlOver(
  send: ControlTransport,
  token: string,
  close: () => void,
): TestControl {
  let queue: Promise<unknown> = Promise.resolve();
  const request = <T>(command: string, fields: Record<string, unknown> = {}): Promise<T> => {
    const run = async (): Promise<T> => {
      const line = await send(JSON.stringify({ token, cmd: command, ...fields }), command);
      const reply = JSON.parse(line) as { ok: boolean; error?: string } & T;
      if (!reply.ok) throw new Error(`test control "${command}" failed: ${reply.error ?? "no reason given"}`);
      return reply;
    };
    const result = queue.then(run, run);
    queue = result.catch(() => undefined);
    return result;
  };

  return {
    signIn: async (homeserver, user, password) => {
      const reply = await request<{ user_id: string }>("sign_in", { homeserver, user, password });
      return reply.user_id;
    },
    openRoom: async (roomId) => {
      await request("open_room", { room_id: roomId });
    },
    sendText: async (roomId, body) => {
      await request("send_text", { room_id: roomId, body });
    },
    state: async () => request<AppState>("state"),
    join: async (roomId) => {
      await request("join", { room_id: roomId });
    },
    leave: async () => {
      await request("leave");
    },
    startScreenShare: async () => {
      await request("start_screen_share");
    },
    stopScreenShare: async () => {
      await request("stop_screen_share");
    },
    mediaState: async () => {
      const reply = await request<MediaStateReply>("media_state");
      return {
        joined: reply.joined,
        call: reply.call,
        roomId: reply.room_id,
        error: reply.error,
        microphone: reply.microphone,
        camera: reply.camera,
        screen: reply.screen,
        participants: reply.participants,
      };
    },
    close,
  };
}

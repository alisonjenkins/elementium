#!/usr/bin/env python3
"""Time the User Story 1 checks SC-002, SC-003, SC-004 and SC-007 against the local test stack.

Starts the stack (`docker compose up -d`), provisions an account with 200 joined rooms,
launches the release app built with `--features test-control`, drives it over the control
socket (crates/elementium-app/src/test_control.rs) and prints one JSON document:

  sc002_fresh_sign_in   sign_in command sent -> room list holds >= ROOMS rooms
  sc002_restored        process start -> room list holds >= ROOMS rooms, session restored
  sc003_message         homeserver 200 on send -> event in the open room's timeline, once the open room has settled (sc003_cold_start_s is the wait before that)

  sc007_frames          frame times from the app's own diagnostics (`frames` command) over fixed windows with the 200-room list showing: idle, and while messages arrive in the open timeline
  sc004_decrypt         encrypted history, written by two accounts, read by a second session of the first account before and after restoring from the recovery passphrase

Each of the first three is repeated N times; the output carries every sample plus median and max in seconds.

Isolation: every launch gets HOME and the XDG dirs under a temp dir inside the worktree
and no D-Bus session address, so the user's data and Secret Service are never read or
written. Nothing is printed of passwords or the per-run control token.

    ./test-env/measure-us1.py [--binary PATH] [--runs 5] [--rooms 200] [--keep-stack]
"""
import argparse
import json
import os
import secrets
import shutil
import socket
import statistics
import subprocess
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
HS = "http://localhost:8008"
LIVE_ALIAS = "timing-live"
# Longer than the 5 s target so a miss is a number, not a timeout.
ROOM_LIST_WAIT = 60.0
RESTORE_PROBE_WAIT = 30.0
POLL = 0.02
# SC-003: a message from another user is in the open room's timeline within this many seconds.
SC003_TARGET = 2.0
COLD_START_WAIT = 30
WARMUP_MAX_PROBES = 20


def log(**fields):
    print(" ".join(f"{k}={v}" for k, v in fields.items()), file=sys.stderr, flush=True)


def http(method, path, token=None, body=None):
    req = urllib.request.Request(
        HS + path,
        method=method,
        data=None if body is None else json.dumps(body).encode(),
        headers={"Content-Type": "application/json"},
    )
    if token:
        req.add_header("Authorization", f"Bearer {token}")
    try:
        with urllib.request.urlopen(req, timeout=30) as resp:
            return resp.status, json.load(resp)
    except urllib.error.HTTPError as err:
        return err.code, json.load(err)


def wait_for_homeserver():
    deadline = time.monotonic() + 180
    while time.monotonic() < deadline:
        try:
            if http("GET", "/_matrix/client/versions")[0] == 200:
                return
        except (urllib.error.URLError, OSError, ValueError):
            pass
        time.sleep(1)
    raise SystemExit("homeserver did not come up on " + HS)


def provision(rooms):
    env = dict(os.environ, ROOMS=str(rooms))
    out = subprocess.run(
        [str(HERE / "provision.sh")], env=env, check=True, capture_output=True, text=True
    )
    sys.stderr.write(out.stderr)
    data = json.loads(out.stdout)
    if data.get("joined_rooms", 0) < rooms:
        raise SystemExit(f"provision left {data.get('joined_rooms')} rooms, wanted {rooms}")
    return data


def live_room(p1, p2):
    """An unencrypted room both testers are in, so curl can post plain text into it."""
    server = p1["user_id"].split(":", 1)[1]
    alias = f"#{LIVE_ALIAS}:{server}"
    status, body = http(
        "POST",
        "/_matrix/client/v3/createRoom",
        p1["access_token"],
        {"preset": "public_chat", "name": "Timing live", "room_alias_name": LIVE_ALIAS},
    )
    if status == 200:
        room = body["room_id"]
    else:
        status, body = http("GET", "/_matrix/client/v3/directory/room/" + alias.replace("#", "%23").replace(":", "%3A"))
        if status != 200:
            raise SystemExit(f"cannot create or resolve {alias}: {status}")
        room = body["room_id"]
    status, _ = http("POST", f"/_matrix/client/v3/join/{room}", p2["access_token"], {})
    if status != 200:
        raise SystemExit(f"tester2 could not join {room}: {status}")
    return room


class App:
    """One launch of the app with a private data root and a control socket."""

    def __init__(self, binary, root, tag):
        self.root = root
        self.token = secrets.token_urlsafe(24)
        with socket.socket() as s:
            s.bind(("127.0.0.1", 0))
            self.port = s.getsockname()[1]
        for sub in ("home", "data", "config", "cache"):
            (root / sub).mkdir(parents=True, exist_ok=True)
        env = dict(os.environ)
        # A dead bus path, not just an unset variable: libdbus falls back to
        # $XDG_RUNTIME_DIR/bus, which is the real session's Secret Service.
        env["DBUS_SESSION_BUS_ADDRESS"] = f"unix:path={root}/no-bus"
        # XWayland, not native Wayland: a Wayland window the compositor does not show gets no
        # frame callbacks, the Bevy loop stops, and control commands are never answered.
        env.pop("WAYLAND_DISPLAY", None)
        # No vsync: with it a window the compositor is not showing is presented once a second,
        # and every control reply waits for that frame (median 1 s per `state` call).
        env["MESA_VK_WSI_PRESENT_MODE"] = "immediate"
        env["XDG_SESSION_TYPE"] = "x11"
        env.setdefault("DISPLAY", ":0")
        if "XAUTHORITY" not in env and (Path.home() / ".Xauthority").exists():
            env["XAUTHORITY"] = str(Path.home() / ".Xauthority")
        env.update(
            HOME=str(root / "home"),
            XDG_DATA_HOME=str(root / "data"),
            XDG_CONFIG_HOME=str(root / "config"),
            XDG_CACHE_HOME=str(root / "cache"),
            ELEMENTIUM_TEST_CONTROL_ADDR=f"127.0.0.1:{self.port}",
            ELEMENTIUM_TEST_CONTROL_TOKEN=self.token,
            # Unlocks the encrypted-file secret store; with the dead bus above the file, under
            # the private XDG_CONFIG_HOME, is the only store the app can reach.
            ELEMENTIUM_TEST_SECRET_PASSPHRASE=PASSPHRASE,
        )
        self.log = open(root / f"app-{tag}.log", "wb")
        self.started = time.monotonic()
        self.proc = subprocess.Popen(
            [str(binary)], env=env, stdout=self.log, stderr=subprocess.STDOUT
        )
        self.sock = None
        self.reader = None

    def connect(self, timeout=60):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if self.proc.poll() is not None:
                raise RuntimeError(f"app exited with {self.proc.returncode} before listening")
            try:
                self.sock = socket.create_connection(("127.0.0.1", self.port), timeout=1)
                self.sock.settimeout(COMMAND_WAIT)
                self.reader = self.sock.makefile("rb")
                return
            except OSError:
                time.sleep(0.02)
        raise RuntimeError("control socket never came up")

    def cmd(self, cmd, **fields):
        line = json.dumps({"token": self.token, "cmd": cmd, **fields}) + "\n"
        self.sock.sendall(line.encode())
        reply = json.loads(self.reader.readline())
        if not reply.get("ok"):
            raise RuntimeError(f"{cmd} failed: {reply.get('error')}")
        return reply

    def state(self):
        return self.cmd("state")

    def stop(self):
        if self.proc.poll() is None:
            self.proc.terminate()
            try:
                self.proc.wait(10)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait()
        self.log.close()


COMMAND_WAIT = 45
PASSPHRASE = secrets.token_urlsafe(24)
# Protects the recovery key of the SC-004 account; random per run, only ever sent to the
# app's loopback control socket.
RECOVERY_PASSPHRASE = secrets.token_urlsafe(24)
FRAME_WINDOW_S = 10
SC004_MESSAGES = 20
SC004_RESTORE_WAIT = 90


def wait_rooms(app, want, limit):
    """Seconds (monotonic) when the room list first holds `want` rooms, or None."""
    deadline = time.monotonic() + limit
    while time.monotonic() < deadline:
        st = app.state()
        if st["sync"] == "ready" and len(st["rooms"]) >= want:
            return time.monotonic()
        if st["sync"] == "error":
            raise RuntimeError(f"room list error: {st.get('sync_error')}")
        time.sleep(POLL)
    return None


def summary(samples):
    ok = [s for s in samples if s is not None]
    return {
        "samples_s": [None if s is None else round(s, 3) for s in samples],
        "median_s": round(statistics.median(ok), 3) if ok else None,
        "max_s": round(max(ok), 3) if ok else None,
        "misses": len(samples) - len(ok),
    }


def state_round_trip(binary, work):
    """Median seconds for one `state` call on a signed-out app: the polling floor."""
    root = work / "overhead"
    shutil.rmtree(root, ignore_errors=True)
    app = App(binary, root, "overhead")
    try:
        app.connect()
        times = []
        for _ in range(20):
            t = time.monotonic()
            app.state()
            times.append(time.monotonic() - t)
        return statistics.median(times)
    finally:
        app.stop()
        shutil.rmtree(root, ignore_errors=True)


def fresh_sign_in(binary, work, creds, rooms, n):
    samples = []
    for i in range(n):
        root = work / f"fresh-{i}"
        shutil.rmtree(root, ignore_errors=True)
        app = App(binary, root, "fresh")
        try:
            app.connect()
            t0 = time.monotonic()
            app.cmd("sign_in", homeserver=HS, user=creds["user"], password=creds["password"])
            t1 = time.monotonic()
            t2 = wait_rooms(app, rooms, ROOM_LIST_WAIT)
            samples.append(None if t2 is None else t2 - t0)
            log(event="fresh_sign_in", run=i, sign_in_s=round(t1 - t0, 3), total_s=samples[-1])
        finally:
            app.stop()
            if sys.exc_info()[0] is None:
                shutil.rmtree(root, ignore_errors=True)
    return samples


def restored(binary, work, creds, rooms, n):
    """Sign in once, quit, then relaunch on the same data. None when nothing is restored."""
    root = work / "restore"
    shutil.rmtree(root, ignore_errors=True)
    first = App(binary, root, "seed")
    try:
        first.connect()
        first.cmd("sign_in", homeserver=HS, user=creds["user"], password=creds["password"])
        if wait_rooms(first, rooms, ROOM_LIST_WAIT) is None:
            raise RuntimeError("seed sign-in never produced the room list")
        if not (root / "config" / "Elementium" / "secrets.enc").exists():
            raise RuntimeError("session secrets did not land in the private encrypted file")
    finally:
        first.stop()
    samples, gap = [], None
    for i in range(n):  # a relaunch on the same data; stops at the first that restores nothing
        app = App(binary, root, f"restore-{i}")
        try:
            app.connect()
            t = wait_rooms(app, rooms, RESTORE_PROBE_WAIT if i == 0 else ROOM_LIST_WAIT)
            if t is None:
                st = app.state()
                gap = f"auth={st['auth']} sync={st['sync']} sign_in_error={st.get('sign_in_error')}"
                break
            samples.append(t - app.started)
            log(event="restore", run=i, total_s=round(samples[-1], 3))
        finally:
            app.stop()
    if gap is None:
        shutil.rmtree(root, ignore_errors=True)
    return samples, gap


def probe(app, p2, room, body_prefix, wait):
    """Send one message from the second user; seconds until it is in the app's timeline, or None."""
    status, reply = http(
        "PUT",
        f"/_matrix/client/v3/rooms/{room}/send/m.room.message/{secrets.token_hex(8)}",
        p2["access_token"],
        {"msgtype": "m.text", "body": f"{body_prefix} {secrets.token_hex(4)}"},
    )
    t0 = time.monotonic()
    if status != 200:
        raise RuntimeError(f"send failed: {status}")
    event_id = reply["event_id"]
    while time.monotonic() - t0 < wait:
        if any(e.get("event_id") == event_id for e in app.state()["timeline"]):
            return time.monotonic() - t0
        time.sleep(POLL)
    return None


def message_latency(binary, work, creds, p2, room, n):
    root = work / "live"
    shutil.rmtree(root, ignore_errors=True)
    app = App(binary, root, "live")
    samples = []
    try:
        app.connect()
        app.cmd("sign_in", homeserver=HS, user=creds["user"], password=creds["password"])
        if wait_rooms(app, 1, ROOM_LIST_WAIT) is None:
            raise RuntimeError("room list never loaded")
        # The list can hold other rooms before the one under test has synced in.
        deadline = time.monotonic() + ROOM_LIST_WAIT
        while all(r.get("id") != room for r in app.state()["rooms"]):
            if time.monotonic() > deadline:
                raise RuntimeError(f"room {room} never reached the room list")
            time.sleep(POLL)
        app.cmd("open_room", room_id=room)
        # The event cache works through the initial sync's 200 rooms one at a time, and a message
        # for the open room queues behind them (110 s measured). SC-003 is about a settled
        # client, so probe until one lands within the target, and report that wait on its own.
        warm_start = time.monotonic()
        for i in range(WARMUP_MAX_PROBES):
            seen = probe(app, p2, room, f"sc003 warmup {i}", COLD_START_WAIT)
            log(event="warmup", run=i, latency_s=seen)
            if seen is not None and seen < SC003_TARGET:
                break
        else:
            raise RuntimeError("the open room never settled to a live timeline")
        cold_start = time.monotonic() - warm_start
        log(event="settled", after_s=round(cold_start, 1))
        for i in range(n):
            seen = probe(app, p2, room, f"sc003 probe {i}", 30)
            samples.append(seen)
            log(event="message", run=i, latency_s=seen)
            time.sleep(0.5)
    finally:
        app.stop()
        shutil.rmtree(root, ignore_errors=True)
    return samples, cold_start


def frame_window(app, seconds, during=None):
    """Frame statistics over `seconds`; `during` is called repeatedly to cause activity."""
    app.cmd("frames", clear=True)
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if during:
            during()
        time.sleep(0.25)
    return app.cmd("frames")


def rounded(stats):
    return {k: round(v, 2) for k, v in stats.items() if k != "ok"}


def sc007(binary, work, creds, p2, room, rooms):
    """Frame times with the full room list drawn, idle and with timeline traffic.

    The app has no scrollable list or timeline yet (rooms and rows are laid out whole), so
    there is nothing to scroll: this is the cost of drawing and rebuilding those views.
    """
    root = work / "frames"
    shutil.rmtree(root, ignore_errors=True)
    app = App(binary, root, "frames")
    try:
        app.connect()
        app.cmd("sign_in", homeserver=HS, user=creds["user"], password=creds["password"])
        if wait_rooms(app, rooms, ROOM_LIST_WAIT) is None:
            raise RuntimeError("room list never loaded")
        app.cmd("open_room", room_id=room)
        time.sleep(5)  # first layout and glyph work after the list appears
        idle = frame_window(app, FRAME_WINDOW_S)
        log(event="frames", window="idle", **rounded(idle))
        sent = []

        def chatter():
            if len(sent) < FRAME_WINDOW_S * 2:
                status, _ = http(
                    "PUT",
                    f"/_matrix/client/v3/rooms/{room}/send/m.room.message/{secrets.token_hex(8)}",
                    p2["access_token"],
                    {"msgtype": "m.text", "body": f"sc007 traffic {len(sent)}"},
                )
                if status == 200:
                    sent.append(1)

        busy = frame_window(app, FRAME_WINDOW_S, chatter)
        log(event="frames", window="traffic", **rounded(busy))
        shown = len(app.state()["rooms"])
    finally:
        app.stop()
        shutil.rmtree(root, ignore_errors=True)
    return {"rooms_shown": shown, "window_s": FRAME_WINDOW_S,
            "messages_during_traffic": len(sent),
            "idle": rounded(idle), "traffic": rounded(busy)}


def encrypted_room(owner, other):
    status, body = http(
        "POST",
        "/_matrix/client/v3/createRoom",
        owner["access_token"],
        {
            "preset": "private_chat",
            "name": f"SC-004 {secrets.token_hex(3)}",
            "invite": [other["user_id"]],
            "initial_state": [{
                "type": "m.room.encryption",
                "state_key": "",
                "content": {"algorithm": "m.megolm.v1.aes-sha2"},
            }],
        },
    )
    if status != 200:
        raise SystemExit(f"cannot create the encrypted room: {status}")
    room = body["room_id"]
    status, _ = http("POST", f"/_matrix/client/v3/join/{room}", other["access_token"], {})
    if status != 200:
        raise SystemExit(f"{other['user_id']} could not join {room}: {status}")
    return room


def sign_in_with_room(app, user, password, room):
    app.connect()
    app.cmd("sign_in", homeserver=HS, user=user, password=password)
    deadline = time.monotonic() + ROOM_LIST_WAIT
    while all(r.get("id") != room for r in app.state()["rooms"]):
        if time.monotonic() > deadline:
            raise RuntimeError(f"room {room} never reached the room list")
        time.sleep(POLL)
    app.cmd("open_room", room_id=room)


def readable(state, prefix=""):
    """(events the app shows as readable, events it shows as undecryptable).

    `prefix` limits the readable count to messages whose body starts with it: the timeline also
    holds state events (membership, encryption) that are readable without any key.
    """
    ev = state["timeline"]
    ok = sum(e.get("decryption") in ("plain", "decrypted") and e.get("body", "").startswith(prefix)
             for e in ev)
    return ok, sum(e.get("decryption") == "utd" for e in ev)


def wait_readable(app, want, limit, prefix=""):
    """Seconds until `want` events are readable in the open timeline (None if never), and counts."""
    t0 = time.monotonic()
    while True:
        ok, bad = readable(app.state(), prefix)
        if ok >= want or time.monotonic() - t0 > limit:
            return (time.monotonic() - t0 if ok >= want else None), ok, bad
        time.sleep(0.25)


def backed_up_sessions(user, room):
    """How many of the room's megolm sessions the homeserver's key backup holds for `user`."""
    status, version = http("GET", "/_matrix/client/v3/room_keys/version", user["access_token"])
    if status != 200:
        return None
    status, keys = http(
        "GET", f"/_matrix/client/v3/room_keys/keys/{room}?version={version['version']}",
        user["access_token"],
    )
    return len(keys.get("sessions", {})) if status == 200 else None


def fresh_user(prefix):
    """Register a new account: an account holds one key backup, so each run needs its own."""
    name = f"{prefix}{secrets.token_hex(4)}"
    password = secrets.token_urlsafe(16)
    status, body = http("POST", "/_matrix/client/v3/register", body={
        "username": name, "password": password,
        "auth": {"type": "m.login.dummy"}, "inhibit_login": False,
    })
    if status != 200:
        raise SystemExit(f"cannot register {name}: {status}")
    return {"name": name, "password": password, "user_id": body["user_id"],
            "access_token": body["access_token"]}


SC004_PREFIX = "sc004 message"


def sc004(binary, work):
    """History written by two accounts, read by a new session of the first after a restore.

    Session A (a new account) turns on recovery behind a passphrase, then A and C (a second new account) post
    SC004_MESSAGES encrypted messages between them. Session B is a fresh sign-in of A's account:
    it cannot read the history until it restores from the passphrase. The denominator is what
    A itself can read, as SC-004 defines it.
    """
    p2, p3 = fresh_user("crypto-a-"), fresh_user("crypto-c-")
    room = encrypted_room(p2, p3)
    roots = {tag: work / f"crypto-{tag}" for tag in "abc"}
    for r in roots.values():
        shutil.rmtree(r, ignore_errors=True)
    a, c = App(binary, roots["a"], "a"), App(binary, roots["c"], "c")
    b = None
    try:
        sign_in_with_room(a, p2["name"], p2["password"], room)
        sign_in_with_room(c, p3["name"], p3["password"], room)
        a.cmd("setup_recovery", passphrase=RECOVERY_PASSPHRASE)
        for i in range(SC004_MESSAGES):
            (a if i % 2 == 0 else c).cmd("send_text", room_id=room, body=f"{SC004_PREFIX} {i}")
        wait_readable(a, SC004_MESSAGES, 60, SC004_PREFIX)
        # Key backup uploads run in the background; give them time to land before B asks.
        time.sleep(10)
        a_ok, a_bad = readable(a.state(), SC004_PREFIX)  # the final count: the wait above stops at the first 20
        log(event="session_a", readable=a_ok, unreadable=a_bad)
        backed_up = backed_up_sessions(p2, room)
        log(event="server_backup", sessions=backed_up)
        b = App(binary, roots["b"], "b")
        sign_in_with_room(b, p2["name"], p2["password"], room)
        time.sleep(5)
        _, b_before, b_bad_before = wait_readable(b, a_ok, 5, SC004_PREFIX)
        log(event="session_b_before", readable=b_before, unreadable=b_bad_before)
        t0 = time.monotonic()
        b.cmd("restore_recovery", passphrase=RECOVERY_PASSPHRASE)
        restore_s = time.monotonic() - t0
        seen_s, b_after, b_bad_after = wait_readable(b, a_ok, SC004_RESTORE_WAIT, SC004_PREFIX)
        reopened = False
        if seen_s is None:
            # The timeline may not re-decrypt in place; opening the room again is what a user does.
            b.cmd("open_room", room_id=room)
            reopened = True
            seen_s, b_after, b_bad_after = wait_readable(b, a_ok, SC004_RESTORE_WAIT, SC004_PREFIX)
        enc = b.state()["encryption"]
        time.sleep(10)
        late_ok, _ = readable(b.state(), SC004_PREFIX)
    finally:
        for app in (a, b, c):
            if app:
                app.stop()
        keep = os.environ.get("SC004_KEEP_LOGS")  # a directory to copy the apps' logs into
        if keep:
            Path(keep).mkdir(parents=True, exist_ok=True)
            for tag, r in roots.items():
                for f in r.glob("app-*.log"):
                    shutil.copy(f, Path(keep) / f"{tag}-{f.name}")
        for r in roots.values():
            shutil.rmtree(r, ignore_errors=True)
    return {
        "sent": SC004_MESSAGES,
        "readable_in_a": a_ok,
        "readable_in_b_before_restore": b_before,
        "readable_in_b_after_restore": b_after,
        "unreadable_in_b_after_restore": b_bad_after,
        "ratio": round(b_after / a_ok, 4) if a_ok else None,
        "restore_command_s": round(restore_s, 2),
        "readable_after_s": None if seen_s is None else round(seen_s, 2),
        "reopened_room": reopened,
        "server_backup_sessions": backed_up,
        "readable_in_b_10s_later": late_ok,
        "encryption_after": enc,
    }


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--binary", default=str(ROOT / "target/release/elementium-app"))
    ap.add_argument("--runs", type=int, default=5)
    ap.add_argument("--rooms", type=int, default=200)
    ap.add_argument("--only", default="fresh,restore,message",
                    help="comma list of checks to run: fresh, restore, message, frames, decrypt")
    ap.add_argument("--keep-stack", action="store_true", help="leave docker compose running")
    args = ap.parse_args()

    binary = Path(args.binary)
    if not binary.exists():
        raise SystemExit(f"{binary} not built; cargo build -p elementium-app --release --features test-control")
    work = ROOT / "target" / "timing-run"
    work.mkdir(parents=True, exist_ok=True)

    started_stack = False
    already_up = subprocess.run(["docker", "compose", "ps", "-q"], cwd=HERE, check=True,
                                capture_output=True, text=True).stdout.strip() != ""
    try:
        # Idempotent; the config must exist before synapse starts.
        subprocess.run([str(HERE / "configure-synapse.sh")], cwd=HERE, check=True,
                       stdout=subprocess.DEVNULL)
        subprocess.run(["docker", "compose", "up", "-d"], cwd=HERE, check=True,
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        started_stack = not already_up
        wait_for_homeserver()
        prov = provision(args.rooms)
        p1, p2 = prov["participants"][0], prov["participants"][1]
        creds = {"user": "tester1", "password": "test-password-1"}
        room = live_room(p1, p2)

        overhead = state_round_trip(binary, work)
        want = set(args.only.split(","))
        fresh = fresh_sign_in(binary, work, creds, args.rooms, args.runs) if "fresh" in want else []
        rest, gap = [], "not run"
        if "restore" in want:
            try:
                rest, gap = restored(binary, work, creds, args.rooms, args.runs)
            except RuntimeError as err:
                rest, gap = [], f"seed failed: {err}"
        msg, cold = message_latency(binary, work, creds, p2, room, args.runs) if "message" in want else ([], None)

        frames = None
        if "frames" in want:
            frames = sc007(binary, work, creds, p2, room, args.rooms)
        crypto = None
        if "decrypt" in want:
            crypto = sc004(binary, work)

        result = {
            "measured_at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
            "binary": str(binary.relative_to(ROOT)) if binary.is_relative_to(ROOT) else str(binary),
            "rooms": args.rooms,
            "runs": args.runs,
            "loadavg_1m": round(os.getloadavg()[0], 2),
            "state_round_trip_s": round(overhead, 4),
            "sc002_fresh_sign_in": summary(fresh),
            "sc002_restored": {**summary(rest), "unavailable": gap},
            "sc003_message": summary(msg),
            "sc003_cold_start_s": None if cold is None else round(cold, 1),
            "sc007_frames": frames,
            "sc004_decrypt": crypto,
        }
        print(json.dumps(result, indent=2))
    finally:
        if started_stack and not args.keep_stack:
            subprocess.run(["docker", "compose", "stop"], cwd=HERE,
                           stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


if __name__ == "__main__":
    main()

/**
 * The redactor is the only thing standing between a captured call and a checked-in secret,
 * so it is tested against a sample built to contain every kind of secret a call carries.
 * All values below are invented.
 */
import { describe, expect, test } from "vitest";
import { createRedactor, findCaptureSecrets, findSecrets, type WireEntry } from "./wire-capture";

const FAKE_TOKEN = "syt_ZmFrZXVzZXI_AbCdEfGhIjKlMnOpQrSt_1a2b3c";
const FAKE_KEY = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8";
const FAKE_JWT =
  "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiJmYWtlIiwidmlkZW8iOnt9fQ.c2lnbmF0dXJlLWZha2UtYWJjZGVmZ2hpams";
const FAKE_EVENT_ID = "$Zm9vYmFyYmF6cXV4Zm9vYmFyYmF6cXV4Zm9vYmFyYmF6cXV4";

const sample = {
  type: "io.element.call.encryption_keys",
  sender: "@tester1:localhost",
  content: {
    call_id: "",
    device_id: "DEVICEID01",
    keys: [{ index: 3, key: FAKE_KEY }],
    sent_ts: 1700000000000,
  },
  openid_token: {
    access_token: FAKE_TOKEN,
    token_type: "Bearer",
    matrix_server_name: "localhost",
    expires_in: 3600,
  },
  jwt: FAKE_JWT,
  note: `bearer ${FAKE_TOKEN} and ${FAKE_JWT} inline`,
  event_id: FAKE_EVENT_ID,
  replaces: FAKE_EVENT_ID,
};

describe("createRedactor", () => {
  const out = JSON.stringify(createRedactor().value(sample));

  test("no secret survives", () => {
    expect(out).not.toContain(FAKE_TOKEN);
    expect(out).not.toContain(FAKE_KEY);
    expect(out).not.toContain(FAKE_JWT);
    expect(out).not.toContain(FAKE_EVENT_ID);
    expect(findSecrets(out)).toEqual([]);
  });

  test("structure and non-secret fields are kept", () => {
    const o = JSON.parse(out) as typeof sample;
    expect(o.type).toBe("io.element.call.encryption_keys");
    expect(o.content.keys[0]?.index).toBe(3);
    expect(o.content.device_id).toBe("DEVICEID01");
    expect(o.openid_token.matrix_server_name).toBe("localhost");
    expect(o.openid_token.expires_in).toBe(3600);
  });

  test("the same event id maps to the same placeholder", () => {
    const o = JSON.parse(out) as typeof sample;
    expect(o.event_id).toBe(o.replaces);
    expect(o.event_id).toMatch(/^\$EVENT_\d+$/);
  });

  test("an Olm ciphertext object is dropped whole, including the identity keys it is keyed by", () => {
    const curve = "Zm9vYmFyQmF6UXV4MTIzNDU2Nzg5MGFiY2RlZmdoaWo";
    const o = JSON.stringify(
      createRedactor().value({
        type: "m.room.encrypted",
        content: { ciphertext: { [curve]: { body: "AwogQmFzZTY0Qm9keQ", type: 0 } }, sender_key: curve },
      }),
    );
    expect(o).not.toContain(curve);
    expect(o).not.toContain("AwogQmFzZTY0Qm9keQ");
    expect(findSecrets(o)).toEqual([]);
    expect(o).toContain("m.room.encrypted");
  });

  test("a state-event url stays readable once percent-decoded", () => {
    const u = createRedactor().url(
      "http://localhost:8008/_matrix/client/v3/rooms/!EodM8Bpw1Zzust%3Alocalhost/state/org.matrix.msc3401.call.member/_%40tester1%3Alocalhost_DEVICEID01_m.call",
    );
    expect(u).toContain("/state/org.matrix.msc3401.call.member/_@tester1:localhost_DEVICEID01_m.call");
    expect(u).toContain("!EodM8Bpw1Zzust:localhost");
  });

  test("a path of readable segments is not mistaken for one base64 run", () => {
    const u = createRedactor().url(
      "http://localhost:8008/_matrix/client/v3/sendToDevice/m.room.encrypted/a06eccf86b7d41e089fc50464ace46fb",
    );
    expect(u).toContain("/_matrix/client/v3/sendToDevice/m.room.encrypted/");
  });

  test("urls lose token query parameters", () => {
    const u = createRedactor().url(`http://localhost:8008/x?access_token=${FAKE_TOKEN}&a=b`);
    expect(u).not.toContain(FAKE_TOKEN);
    expect(u).toContain("a=b");
  });
});

describe("findSecrets", () => {
  test("flags what a leak looks like", () => {
    expect(findSecrets(FAKE_TOKEN).length).toBeGreaterThan(0);
    expect(findSecrets(FAKE_JWT).length).toBeGreaterThan(0);
    expect(findSecrets(FAKE_KEY).length).toBeGreaterThan(0);
    expect(findSecrets("test-password-1").length).toBeGreaterThan(0);
  });
  test("passes ordinary content", () => {
    expect(findSecrets('{"type":"m.room.member","state_key":"@a:localhost"}')).toEqual([]);
  });
});

describe("findCaptureSecrets", () => {
  const entry = (url: string): WireEntry => ({ at: 0, kind: "http", method: "PUT", url });

  test("a readable matrix path is not a leak", () => {
    const e = entry("http://localhost:8008/_matrix/client/v3/sendToDevice/m.room.encrypted/<id>");
    expect(findCaptureSecrets([e]).leaks).toEqual([]);
  });

  test("a token inside a url segment is still a leak", () => {
    const e = entry(`http://localhost:8008/_matrix/client/v3/${FAKE_TOKEN}/x`);
    expect(findCaptureSecrets([e]).leaks.length).toBeGreaterThan(0);
  });
});

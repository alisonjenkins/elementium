/**
 * A video call test may only ever open a camera it was told to open.
 */
import { describe as suite, expect, test } from "vitest";
import { cameraEnv } from "./fake-camera";

suite("cameraEnv", () => {
  test("an audio-only run needs no camera", () => {
    expect(cameraEnv({ video: false, processEnv: {} })).toEqual({});
  });

  test("a video run without ELEMENTIUM_FAKE_CAMERA is refused, never given the real camera", () => {
    expect(() => cameraEnv({ video: true, processEnv: {} })).toThrow(/ELEMENTIUM_FAKE_CAMERA/);
  });

  test("an empty value is refused too", () => {
    expect(() => cameraEnv({ video: true, processEnv: { ELEMENTIUM_FAKE_CAMERA: "" } })).toThrow(
      /ELEMENTIUM_FAKE_CAMERA/,
    );
  });

  test("a video run passes the chosen camera through", () => {
    expect(
      cameraEnv({ video: true, processEnv: { ELEMENTIUM_FAKE_CAMERA: "/dev/video12" } }),
    ).toEqual({ ELEMENTIUM_FAKE_CAMERA: "/dev/video12" });
  });
});

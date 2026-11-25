/**
 * Keep a call test off the developer's real webcam.
 *
 * Without a switch the application ranks real cameras above virtual ones and falls back from
 * one source to the next, so a test that wants "some video" opens whatever is on the desk.
 * `ELEMENTIUM_FAKE_CAMERA` (see `crates/elementium-media/src/fake_camera.rs`) names the one
 * source it may use -- a `/dev/videoN` node fed by `ffmpeg`, or a PipeWire node name -- and
 * the application fails rather than open another.
 *
 * A video run therefore refuses to start unless the switch is set, rather than leaving the
 * application to pick.
 */
export const FAKE_CAMERA_VAR = "ELEMENTIUM_FAKE_CAMERA";

/** The environment that gives the application its camera, or throws if a video run has none. */
export function cameraEnv(options: {
  video: boolean;
  processEnv: Record<string, string | undefined>;
}): Record<string, string> {
  if (!options.video) return {};
  const camera = options.processEnv[FAKE_CAMERA_VAR];
  if (!camera) {
    throw new Error(
      `${FAKE_CAMERA_VAR} is not set: a video run would open the real camera. Point it at a ` +
        "v4l2loopback node fed by ffmpeg (e.g. /dev/video12).",
    );
  }
  return { [FAKE_CAMERA_VAR]: camera };
}

// Thin JS shims for frame E2EE (crates/elementium-web/src/e2ee.rs). Everything that
// decides anything lives in Rust; this file only reaches APIs web-sys does not stabilise
// (RTCRtpScriptTransform, createEncodedStreams, TransformStream callbacks).

export function scriptTransformSupported() {
  return typeof RTCRtpScriptTransform === "function" && typeof Worker === "function";
}

export function encodedStreamsSupported() {
  return (
    typeof RTCRtpSender === "function" &&
    typeof RTCRtpReceiver === "function" &&
    typeof RTCRtpSender.prototype.createEncodedStreams === "function" &&
    typeof RTCRtpReceiver.prototype.createEncodedStreams === "function"
  );
}

// The worker is a classic worker so its handlers exist synchronously: an `rtctransform`
// event fired before the wasm module finished loading is queued here and replayed, not lost.
// The page posts its own compiled module as the first message; loading that, rather than
// letting the glue fetch `*_bg.wasm` by URL, works under any bundler or test runner.
export function spawnWorker(glueUrl, wasmModule, onMessage) {
  const boot = `
    const queue = [];
    let api = null;
    const start = (module) =>
      import(${JSON.stringify(glueUrl)})
        .then(async (m) => {
          await m.default({ module_or_path: module });
          api = { message: m.e2ee_worker_message, transform: m.e2ee_worker_transform };
          queue.splice(0).forEach((f) => f());
        })
        .catch((err) => self.postMessage({ type: "error", message: String(err) }));
    self.onmessage = (e) => {
      if (e.data && e.data.type === "boot") start(e.data.module);
      else if (api) api.message(e.data);
      else queue.push(() => api.message(e.data));
    };
    self.onrtctransform = (e) =>
      api ? api.transform(e.transformer) : queue.push(() => api.transform(e.transformer));
  `;
  const url = URL.createObjectURL(new Blob([boot], { type: "text/javascript" }));
  const worker = new Worker(url);
  worker.onmessage = (e) => onMessage(e.data);
  worker.onerror = (e) => onMessage({ type: "error", message: String(e.message || e) });
  URL.revokeObjectURL(url);
  worker.postMessage({ type: "boot", module: wasmModule });
  return worker;
}

export function postToWorker(worker, message) {
  worker.postMessage(message);
}

export function terminateWorker(worker) {
  worker.terminate();
}

export function postToMain(message) {
  self.postMessage(message);
}

export function setScriptTransform(rtpObject, worker, options) {
  rtpObject.transform = new RTCRtpScriptTransform(worker, options);
}

export function createEncodedStreams(rtpObject) {
  const { readable, writable } = rtpObject.createEncodedStreams();
  return { readable, writable };
}

export function streamsReadable(streams) {
  return streams.readable;
}

export function streamsWritable(streams) {
  return streams.writable;
}

export function pipeThrough(readable, writable, onFrame) {
  const ts = new TransformStream({
    transform(frame, controller) {
      onFrame(frame, controller);
    },
  });
  readable
    .pipeThrough(ts)
    .pipeTo(writable)
    .catch(() => {});
}

export function frameData(frame) {
  return new Uint8Array(frame.data);
}

export function enqueueFrame(controller, frame, bytes) {
  const buf = new ArrayBuffer(bytes.length);
  new Uint8Array(buf).set(bytes);
  frame.data = buf;
  controller.enqueue(frame);
}

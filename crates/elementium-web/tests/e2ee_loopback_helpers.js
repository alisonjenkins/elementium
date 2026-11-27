// Test-only media and peer-connection plumbing for e2ee_loopback.rs.
// Media is synthesised: a canvas for video, an oscillator for audio. Nothing here calls
// getUserMedia or getDisplayMedia, so no camera, microphone or screen is ever requested.

export function makeMedia() {
  const canvas = document.createElement("canvas");
  canvas.width = 320;
  canvas.height = 240;
  const ctx = canvas.getContext("2d");
  let n = 0;
  const timer = setInterval(() => {
    n += 1;
    ctx.fillStyle = `hsl(${(n * 7) % 360}, 80%, 50%)`;
    ctx.fillRect(0, 0, 320, 240);
    ctx.fillStyle = "#fff";
    ctx.fillRect((n * 5) % 300, (n * 3) % 220, 20, 20);
  }, 33);
  const stream = canvas.captureStream(30);

  const audio = new AudioContext();
  const osc = audio.createOscillator();
  const dest = audio.createMediaStreamDestination();
  osc.connect(dest);
  osc.start();
  audio.resume().catch(() => {});
  dest.stream.getAudioTracks().forEach((t) => stream.addTrack(t));

  return {
    stream,
    stop() {
      clearInterval(timer);
      osc.stop();
      audio.close().catch(() => {});
      stream.getTracks().forEach((t) => t.stop());
    },
  };
}

export function mediaStream(media) {
  return media.stream;
}

export function stopMedia(media) {
  media.stop();
}

export function newPeer(insertable) {
  return new RTCPeerConnection({ iceServers: [], encodedInsertableStreams: insertable });
}

// Returns the senders, so the caller can attach the transform before the first frame.
export function addTracks(pc, media) {
  return media.stream.getTracks().map((track) => pc.addTrack(track, media.stream));
}

export function senderKind(sender) {
  return sender.track.kind;
}

export function onTrack(pc, callback) {
  pc.ontrack = (e) => callback(e.receiver, e.track.kind);
}

export async function connect(a, b) {
  a.onicecandidate = (e) => e.candidate && b.addIceCandidate(e.candidate);
  b.onicecandidate = (e) => e.candidate && a.addIceCandidate(e.candidate);
  await a.setLocalDescription(await a.createOffer());
  await b.setRemoteDescription(a.localDescription);
  await b.setLocalDescription(await b.createAnswer());
  await a.setRemoteDescription(b.localDescription);
}

export async function inboundStats(pc) {
  const out = { videoFramesDecoded: 0, videoPackets: 0, audioEnergy: 0, audioPackets: 0 };
  (await pc.getStats()).forEach((r) => {
    if (r.type !== "inbound-rtp") return;
    if (r.kind === "video") {
      out.videoFramesDecoded += r.framesDecoded || 0;
      out.videoPackets += r.packetsReceived || 0;
    } else if (r.kind === "audio") {
      out.audioEnergy += r.totalAudioEnergy || 0;
      out.audioPackets += r.packetsReceived || 0;
    }
  });
  return out;
}

export function closePeer(pc) {
  pc.close();
}

export function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

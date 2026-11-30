# Data Model: Share OBS Output Over WHIP

## ObsWhipPrefs (persisted, `obs_whip.json` in the app data dir)

| Field | Type | Default | Rules |
| --- | --- | --- | --- |
| `enabled` | bool | `true` | off: nothing listens, menu item reads "OBS (off)" |
| `port` | u16 | 8189 | 1024–65535; a busy port is reported at share time, not at save |

A missing or unreadable file means defaults; a bad field falls back to its default and is
logged once.

## WhipToken (secret, `SecretStore` key `obs-whip-token`)

32 random bytes, base64url without padding (43 chars). Created on first use, replaced on
"Regenerate". `Debug` and `Display` print `WhipToken(<redacted>)`. Compared in constant
time.

## WhipSessionState

```text
Idle ──arm──▶ Listening ──POST ok──▶ Connecting ──first keyframe──▶ Live
  ▲              │                       │                            │
  └──disarm──────┴──────── ICE fail / timeout / DELETE / gate refusal ┴──▶ Ended(reason)
```

`Live { codec, width, height, fps, kbps, path: Passthrough | Transcode }`

`EndReason`: `ObsStopped` (DELETE), `IceFailed`, `NoMedia` (10 s), `BFrames`,
`CodecRefused { offered }`, `PortBusy`, `UserStopped`, `CallEnded`.

## EncodedMedia (platform type)

| Field | Type |
| --- | --- |
| `track` | `TrackKind::Screen` or `TrackKind::ScreenAudio` |
| `keyframe` | bool (video only) |
| `data` | `PlaintextMedia` (Annex B for H.264, raw Opus packet) |

## PublishSpec (platform type)

| Field | Type | Meaning |
| --- | --- | --- |
| `codec` | `Option<VideoCodec>` | `None`: transport chooses (today's behaviour) |
| `size` | `Option<(u32, u32)>` | `None`: transport's initial size |

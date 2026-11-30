# Contract: Photon's WHIP endpoint

RFC 9725 subset, loopback only. Exists only while the feature is enabled and "OBS" is
picked in a call.

Base URL shown to the user: `http://127.0.0.1:<port>/whip`

| Request | Conditions | Response |
| --- | --- | --- |
| `OPTIONS /whip` | any | `204`, `Accept-Post: application/sdp` |
| `POST /whip` | no/invalid bearer | `401`, `WWW-Authenticate: Bearer` (body not read) |
| `POST /whip` | a session is already live | `409` |
| `POST /whip` | `Content-Type` not `application/sdp` | `415` |
| `POST /whip` | head > 8 KB or > 32 headers | `431` |
| `POST /whip` | body > 64 KB or no `Content-Length` | `413` / `411` |
| `POST /whip` | offer has no H.264 pm=1 video or no Opus audio | `406`, plain-text reason |
| `POST /whip` | ok | `201`, `Content-Type: application/sdp`, `Location: /whip/<id>`, `ETag`, body = answer |
| `PATCH /whip/<id>` | any | `405` (no trickle ICE on loopback) |
| `DELETE /whip/<id>` | valid bearer, known id | `200`; session ends with `ObsStopped` |
| `DELETE /whip/<id>` | unknown id | `404` |
| anything else | | `404` / `405` |

Connection rules: one request per connection (`Connection: close`), 5 s read timeout,
bind `127.0.0.1` and `::1` only.

Media rules after 201: ICE-lite, one loopback host candidate, DTLS-SRTP (str0m), receive
only. Video H.264 (no B-slices), audio Opus 48 kHz. PLI sent on keyframe request, at most
every 500 ms. Session ends after 10 s without media.

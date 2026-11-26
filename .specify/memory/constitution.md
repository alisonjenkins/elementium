<!--
Sync Impact Report
- Version: 1.6.0 -> 1.7.0 (MINOR: III's mutation-testing rule materially changed; no
  principle added or removed)
- Modified: III. Tests Come First And Must Be Shown To Fail (after a crate's first full
  run, mutation runs cover only code and tests changed since the last mutation-clean
  commit, recorded in .cargo/mutants-clean; per-checkpoint full-crate runs dropped)
- Templates: plan-template.md OK; spec-template.md OK; tasks-template.md OK
- Propagated: spec 009 quickstart.md §8, research.md R14, tasks.md (checkpoint tasks),
  justfile (mutants-diff, mutants-mark-clean), scripts/mutants-changed.sh
- Deferred: none

Previous report (1.5.0 -> 1.6.0)
- Version: 1.5.0 -> 1.6.0 (MINOR: new principle VII added; no principle removed or redefined)
- Added: VII. Speak The Current Protocol; Extend It Only On Purpose (latest stable Matrix
  spec and MatrixRTC/LiveKit MSC revisions, interop as the yardstick, namespaced optional
  extensions, legacy forms only for interop and marked for removal, a pinned
  protocol-versions record)
- Modified: Governance (VII, like VI, adopted ahead of a failure)
- Templates: plan-template.md OK (Constitution Check is filled per plan from this file);
  spec-template.md OK; tasks-template.md OK (conformance tests are ordinary test tasks)
- Propagated: spec 009 spec.md (FR-027), research.md (R15, protocol versions),
  plan.md (Constitution Check), contracts/matrixrtc-wire.md, tasks.md
- Deferred: none

Previous report (1.4.0 -> 1.5.0)
- Version: 1.4.0 -> 1.5.0 (MINOR: II, III and IV materially expanded; nothing removed)
- Modified: II gains "Observability is designed in" (spans per boundary, correlation ids,
  media-health metrics, user-exportable diagnostics, signals asserted in tests);
  III renamed "Tests Come First And Must Be Shown To Fail" and now requires
  red-green-refactor for all new code, not only bug fixes; IV adds message content and
  recovery secrets to the never-logged list
- Templates: tasks-template.md updated (tests are mandatory, not optional);
  plan-template.md and spec-template.md OK
- Propagated: spec 009 spec.md (FR-025), contracts/call-diagnostics.md (media-health
  fields), research.md (R13), plan.md (Technical Context, Constitution Check), tasks.md
- 1.5.0 follow-up, same day, unreleased: III adds mutation testing (cargo-mutants on
  changed code, survivors killed or justified, an 80% caught target on core and boundary
  crates)
- Deferred: none

Previous report (1.3.0 -> 1.4.0)
- Version: 1.3.0 -> 1.4.0 (MINOR: new principle VI added; no principle removed or redefined)
- Added: VI. Code Stays Easy To Change
- Modified: Governance (notes VI was adopted ahead of a failure, not after one)
- 1.4.0 follow-up, same day, unreleased: VI states its rationale (the platform and
  back-end set is not final) and gains the "adding, dropping or swapping is local" rule
- Templates: plan-template.md OK (Constitution Check is filled per plan from this file);
  spec-template.md OK (no new mandatory section); tasks-template.md OK (boundary checks are
  ordinary foundation tasks)
- Propagated: specs/009-standalone-3d-rewrite/plan.md Constitution Check gains a row for VI;
  tasks.md T046 gains the crate-boundary check
- Deferred: none
-->
# Elementium Constitution

## Core Principles

### I. Errors Name Their Cause (NON-NEGOTIABLE)

Every fallible function returns an error type of its own: one enum per **failure surface**,
one variant per distinct thing that can fail, and each variant carries the underlying error
as a source.

A failure surface is usually a single function. It may be shared by two or more only when
both of these hold:

- *every* caller handles *every* variant identically — `write_audio` and `write_video` fail
  in the same ways and each caller drops the frame and continues; and
- **the error still names which operation produced it.** A shared enum that does not is a
  step backwards from a string, because `RTP write failed` in a log no longer says whether
  the audio or the video path failed, and the two have entirely different consequences.
  Carry the operation as a field — a small `enum` of the operations that share the surface,
  rendered in the `Display` — so the type stays shared while the origin stays legible.

Anything less means separate enums. This replaces a stricter "one enum per function", which
manufactured the near-duplicate code the principle exists to prevent — but the relaxation is
conditional, and the second condition above was added after the first attempt at sharing
lost exactly the information a reader would need.

- **No stringly errors.** `ok_or("something went wrong")`, `map_err(|e| format!(...))` and
  `Box<dyn Error>` at a fallible boundary all destroy the cause. A caller cannot match on a
  string, and a reader cannot tell which of five failure modes occurred.
- **The source is preserved**, via `#[source]` (or `#[from]`), so the chain can be walked.
  A variant that swallows its cause is as bad as a string.
- **Variants are specific.** If a function can fail in five ways, its enum has five
  variants. "Other" and "Unknown" are not variants; they are an admission that the enum was
  not thought through.
- **An error that is returned is logged or handled by its caller, never both dropped and
  silent.** A silent `Err` is invisible twice: absent from the log and absent from the
  behaviour until something downstream misbehaves.
- **A function that receives an error returns one.** If something fallible told you why it
  failed, that reason belongs in a `Result` for the caller to act on or report. Anything that
  converts it to an absence — `Result::ok`, `.ok()?`, `let _ = fallible()`, `if let Ok(v)`
  with no `else` — discards a diagnosis someone else has already paid to produce. The absence
  then travels: a caller sees `None` and cannot say whether the thing was missing, malformed
  or refused, and neither can the log line it writes.

  This binds a private helper as much as a public boundary. A helper returning `Option` where
  it could return `Result` has destroyed the information before its caller had the chance to
  report it, and the caller's warning can then only describe the input as a whole.
  `"1920 x 1080".parse::<u32>()` says precisely which character is wrong; collapse that to
  `None` and someone who typed one stray space must guess which of their two numbers was
  rejected.

  Two good reasons not to, and they are the only ones that need no argument:

  - **There is no diagnosis to carry.** A `strip_prefix` that did not match, a lookup that
    found nothing, a `next()` on an empty iterator. Nothing was diagnosed, so `Option` is the
    honest type and no cause is being thrown away.
  - **The cause cannot be propagated from where it arises** — a `Drop` impl, a best-effort
    debug feature, a callback with a fixed signature. Then drop it *loudly*: log it at the
    point of discard, with a comment saying why it cannot be returned.

  Any other reason is one to state in a comment at the call site, not to leave implied.

This principle is not aesthetic. On 2026-08-09 a single
`ok_or("No pending offer to match answer")?` — a bare string, with no source, no variant and
no tracing call — froze the signalling state of every call, tore the connection down every
fifteen seconds, and read so much like a third-party library's message that it was
attributed to livekit-client for several hours while seven builds were shipped against the
wrong diagnosis. The cost of that one line was an afternoon.

### II. Instrumentation Distinguishes Cause From Consequence

A log line exists to answer a question that could not otherwise be answered.

- **Counters over adjectives.** "Dropping frame" says a symptom. `derived=4 forwarded=0
  ipc_failures=0` says whose fault it is. Prefer instrumentation that separates "we were
  never asked" from "we were asked and refused".
- **A silent early return in code under investigation is a defect.** If a function declines
  to act, it says so, or the log cannot distinguish "never ran" from "ran and declined" —
  which need opposite fixes.
- **Do not over-claim in the message.** A warning that asserts where the fault lies will be
  believed. If the code cannot know, the message must not say.
- **Throttle, do not flood.** A condition that is normal during startup, reported per frame,
  buries the one that is not.

**Observability is designed in, not added during an incident.** The bug that needs a signal
is the one that cannot be reproduced on demand, so the signal has to exist already.

- **Structured, not interpolated.** Use `tracing` spans and events with named fields.
  A value inside a formatted message cannot be queried or counted.
- **Every boundary is a span.** Each call through a Principle VI boundary runs inside a
  span named for the operation. Every call and media path is covered: join, publish,
  subscribe, key exchange, capture, encode, decode, render.
- **Correlation ids join it up.** App instance, session, call and track each carry a
  `CorrelationId`, so one operation's timeline can be rebuilt across crates from the log
  alone.
- **Media health is measured, not inferred.** Each call reports counters and gauges for
  what users notice: frame rate sent and shown, keyframe and PLI rate, jitter, packet loss,
  round-trip time, and audio underruns and overruns. Field names are a contract, written
  before the code.
- **The user can export it.** Call diagnostics and recent logs can be saved from the app
  to one file, redacted under Principle IV, so a bug report carries evidence instead of a
  description.
- **Signals are tested.** A test asserts that the expected span, event or metric is
  emitted, using `elementium-observability-test`. A signal nobody tests disappears in the
  first refactor.
- **Levels mean something.** `error`: something failed and the user is affected. `warn`:
  degraded, but working. `info`: lifecycle (sign-in, join, leave). `debug` and `trace`:
  detail, off by default.

### III. Tests Come First And Must Be Shown To Fail

A test that has never failed proves nothing about the code it claims to cover.

- **Red, green, refactor, for all new code.** Write the test for the behaviour, run it, and
  watch it fail for the reason expected. Then write the least code that passes. Then tidy
  with the test still green. This applies to features as much as to fixes.
- **A bug fix starts with a failing regression test** that reproduces the bug. Run it
  against the unfixed code, watch it fail, then fix. Where that is impractical, revert the
  fix afterwards and confirm the failure.
- **Test through the boundary.** Tests drive code through its public API and the
  Principle VI fakes, not its internals, so a refactor that keeps behaviour keeps the tests
  green.
- **Mutation testing proves the tests can fail.** A green suite says nothing until its
  tests are shown to catch broken code. Each crate gets one full run (`just mutants`).
  After that, a mutant caught once stays caught while neither its code nor its tests
  change, so later runs, before a change lands and at every story checkpoint, mutate only
  what changed since the last mutation-clean commit (`just mutants-diff`): changed lines,
  plus whole source files whose tests changed. A run with no survivors moves that commit
  forward (`just mutants-mark-clean`, recorded in `.cargo/mutants-clean`). A mutant that
  survives in new or changed code is killed by a better test, or is listed in
  `.cargo/mutants.toml` with a comment giving the reason. Core and
  boundary crates (types, platform, client, MatrixRTC, E2EE, secret storage, call media)
  aim for at least 80% of viable mutants caught, per crate. The feature's research.md
  records the measured figure for each crate, starting from the baseline.
- **A stub may not be more permissive than the thing it stands for.** `MediaStreamTrack` was
  stubbed as constructible; browsers throw. No test could catch the resulting crash, and one
  shipped.
- The comment on a test says which regression it pins and what it cost, not what the code
  does.

### IV. Secrets Never Reach The Log

Logs are written to disk and attached to bug reports.

- Never: key material, access tokens, recovery keys and passphrases, SDP bodies (they
  carry ICE credentials and DTLS fingerprints), the contents of signalling payloads, or
  message and event content (bodies, attachments, decrypted payloads).
- Always acceptable: kinds, sizes, counts, indices, non-secret fingerprints, and redacted
  URLs.
- Anything written to disk is created with mode 0600 and refuses to follow an existing path.

### V. The Diagnosis Precedes The Fix

Changing code because a symptom moved is not debugging.

- A fix names the mechanism it addresses, in evidence: a file and line, or a log line with a
  timestamp. "This might be it" is a hypothesis to test, not a commit.
- When a fix does not work, the first question is whether the diagnosis was wrong, not what
  else to change. Seven consecutive builds on 2026-08-09 each took the newest symptom as the
  specification; the result oscillated rather than converged.
- Verify the thing under test is the thing running. A whole test round was spent on a
  snapshot that predated the fix being tested.

### VI. Code Stays Easy To Change

We do not yet know which platforms, back-ends or interface tweaks we will want. So no part
of the code may assume today's set is final: the renderer, the Matrix SDK, the media and
codec back-ends, the platforms and the UI are all expected to change, and are kept loosely
coupled so that each can.

The test for any change: is what it leaves behind easier to change than what it found? Ask
two questions. If the requirement behind this code changed tomorrow, how many files would
change? Can this module's job be said in one sentence without "and"?

- **Boundaries are traits.** Platform, media, codecs, secret storage, the Matrix SDK and
  XR are reached through a trait or a wrapper crate the project owns, never through the
  concrete type from elsewhere.
- **Adding, dropping or swapping is local.** Adding or dropping a platform, or swapping a
  back-end, changes only that implementation and the single wiring point that picks it.
  If it needs an edit anywhere else, the boundary is wrong; fix the boundary first.
- **Nothing leaks past its boundary crate.** A platform `cfg` appears only where backends
  are chosen. A third-party crate is a dependency of the one crate that wraps it: no crate
  outside the UI depends on the renderer, and the UI does not depend on the Matrix SDK
  directly. Plain identifier types may be re-exported. Each rule is enforced by a script
  that `just check` runs, not by review alone.
- **Every boundary has a fake**, so the code behind it can be tested and replaced without
  the real thing. Fakes obey Principle III: they can refuse, as the real thing can.
- **One reason to change per module.** A module that changes for two unrelated reasons is
  two modules. The lint limits on length and arguments are the floor, not the target.
- **Compose, don't branch.** Behaviour that varies is a value or a trait object passed in,
  not a growing `match` on a mode flag. Add a setting only when a real case needs it: an
  unused knob is one more thing that has to keep working.
- **Hard-to-reverse choices are written down.** A dependency, a data or wire format, a
  module boundary: record why it was chosen and what would make it worth revisiting, in the
  feature's research.md or an ADR.
- **Scatter is a finding.** When a change has to touch many unrelated places, say so in the
  review or commit message, and record a refactor task so the next change of that kind
  touches one.

### VII. Speak The Current Protocol; Extend It Only On Purpose

Elementium is one client among many in the same rooms and calls. It is only as useful as
its interop with them, and every private variation of the protocol is a way for another
client to fail to see us.

- **Target the latest stable Matrix specification**, and the latest revisions of the
  MatrixRTC and LiveKit SFU proposals (MSC4143, MSC4195 and the MSCs they depend on, such
  as MSC4140 delayed events and MSC4354 sticky events). Where a proposal is not yet in a
  stable spec release, use its unstable prefixes exactly as the proposal names them.
- **Interop is the yardstick.** Current Element Call and the other current MatrixRTC
  clients must see us, hear us and decrypt us, and we them. A wire shape is confirmed by
  capturing what they send, then pinned by a fixture test, not by reading alone.
- **An extension is deliberate, namespaced and optional.** Anything we add to the
  protocol uses an unstable prefix or our own reversed-domain namespace, never a bare
  `m.` name. It is recorded, with its reason, in an ADR or the feature's spec. Clients
  that lack it must keep working with us: it degrades gracefully, never breaks a call.
- **Legacy forms are kept only for interop, and are marked for removal.** A deprecated
  shape (for example the old `m.call.member` and MSC3401 forms) is sent or read only
  while a current client needs it. Its code says which client needs it, and a removal
  task is recorded.
- **The targeted versions are written down.** A pinned protocol-versions record (spec
  version, MSC numbers and revisions, the Element Call and lk-jwt-service releases
  tested against) lives with the feature and is reviewed when upstream releases or
  merges a proposal. Moving to a new revision is a deliberate change with its own tests.

## Rust Standards

The workspace denies `pedantic`, `nursery`, `unwrap_used`, `expect_used`, `indexing_slicing`,
`arithmetic_side_effects`, `as_conversions`, `panic`, `missing_const_for_fn`,
`too_many_lines` (100) and `too_many_arguments` (7). These are not negotiable per-file.

- Reach for an extracted helper or a grouping struct before an `#[allow]`.
- An `#[allow]` that is genuinely warranted is scoped to the item and carries a comment
  saying why.
- Never place code between an existing `#[allow]` and the item it belongs to; it silently
  transfers the exemption.

## Development Workflow

- **Atomic commits.** One logical change each; reverting one alone leaves the tree building.
- **Commit messages explain why**, including what the bug cost and how it was found. The
  next person debugging this will read the log before the code.
- **Comments say why, never what.** A comment restating the code is noise; a comment
  recording the fault a line prevents is the most valuable thing in the file.
- **Never squash.** Rebase-and-merge, or a merge commit.

## Governance

This constitution supersedes convenience. A change that violates a principle is either
rewritten or the principle is amended deliberately — not waived in passing.

Amendments are made when a failure teaches something general. Each principle here was
written after it was paid for, except VI and VII, which were adopted ahead of the standalone
rewrite (spec 009) at the maintainer's request, so the rewrite does not have to pay for them
first.

**Version**: 1.7.0 | **Ratified**: 2026-08-09 | **Last Amended**: 2026-11-26

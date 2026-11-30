# Feature Specification: Settings Screen

**Created**: 2026-11-30
**Status**: First slice built (framework and five pages)
**Input**: Alison, 2026-11-30: "yeah we should make one" (a proper settings screen), after the
OBS WHIP share thread (spec 012) needed somewhere for its on/off switch, port and token.

## Outcome required

1. One settings screen, opened with **Ctrl+,** or the gear at the foot of the room list's
   rail, shown as a glass card over the dimmed window in the redesign's look (direction B,
   floating islands): pages down the left, the chosen page's rows on the right.
2. **Each feature brings its own page** from its own files. The framework names no feature,
   so adding, dropping or swapping a page touches only that page's plugin (constitution VI).
3. **Each setting is kept in its own file**, read before start-up and written whenever it
   changes, so a choice survives a restart and one unreadable file costs only its own
   choices.
4. **Event driven**: a change is a message, a setting is a Bevy resource, and readers react
   to its change the same frame. No polling, and the closed screen costs nothing (its panel
   sleeps at one pixel like the other dialogs).
5. **Keyboard first** (accessibility rule): every switch, choice, number and button is a Tab
   stop, Shift+Tab goes back, Enter or Space acts, Escape closes. The mouse works on every
   part of it too.

## The framework (`crates/elementium-app/src/settings/`)

| Piece | What a feature does |
| --- | --- |
| `Setting` trait | Implement on a `Resource + Serialize + Deserialize + Default` struct with `#[serde(default)]`, a stable `KEY`, and optionally `sanitised()` to clamp values read from disk. |
| `app.register_setting::<T>()` | Loads `<data dir>/settings-<KEY>.json` in `PreStartup`; saves it in `Last` when the resource changed. In the browser the file is a `localStorage` key. |
| `app.add_settings_page(PageInfo { id, title, order })` | Lists the page; lower `order` first. |
| `publish_rows(&mut pages, id, rows)` | The feature's own system publishes its rows when what they show changes. Unchanged rows do not redraw the screen. |
| `Row` builders | `toggle`, `choice`, `number` (typed, range checked), `value` (read-only text), `note`, plus `.hint(..)` and `.action(id, label)` buttons. |
| `SettingEdited { page, row, edit }` | The feature reads its page's edits (`Toggle`, `Choose`, `Number`, `Action`) and updates its resource; its rows follow. |

The screen (`ui/settings.rs`) only moves the keyboard over the published rows and turns keys
and clicks into `SettingEdited`. Its logic is two plain functions (`press`, `click`), tested
without Bevy. Another dialog opening over it (the sign-out card, the recovery panel, the
device picker) closes it, leaving that dialog the keyboard.

## First pages (`settings/sections/`)

| Page | Rows | Effect |
| --- | --- | --- |
| Account | signed-in user; recovery status with **Manage…**; **Sign out…** | opens the recovery panel or the sign-out card |
| Calls | speaking indicator **Glow / Edge / Dot only**; microphone and camera (**Choose…** in a call) | tile edges follow the look at once (`stage_chrome::edge_look`); opens the device picker |
| Notifications | desktop notifications on/off | rooms are still watched while off, so turning it on replays nothing |
| Telemetry | where OTLP goes this run, or how to opt in; **Save diagnostics** | read-only status; OTLP stays opt-in by environment, chosen before start-up |
| Keyboard shortcuts | every shortcut | read-only |

## Next pages (each its own PR, from its own module)

- **OBS (WHIP)** (spec 012): on/off (default on), port (1024–65535, default 8189), token with
  Copy and Regenerate (token in `SecretStore`), WHIP URL with Copy, help text. The OBS thread
  adds it from `obs/` with the API above.
- **Devices outside a call**: preferred microphone, camera and speaker, used when a call
  starts (needs the call controls to accept a preferred device).
- **Telemetry endpoint** chosen in the screen instead of the environment (needs logging to
  read the setting before it starts).
- **Appearance**: reduce motion, density.

## Out of scope for this slice

Free text fields (the OBS port is a number, which the screen supports), per-account settings
(settings are per device), and syncing settings through the homeserver's account data.

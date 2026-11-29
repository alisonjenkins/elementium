//! Draw a frame only when there is something new to show.
//!
//! Bevy's default runs the whole app (every system, every render pass) at the display's
//! refresh rate, even when nothing on screen changes. A chat client is idle almost all the
//! time, so that cost is nearly all waste and drains laptop and phone batteries. This plugin
//! puts the event loop in Bevy's reactive mode: a frame runs only for
//!
//! - window input (pointer over the window, keys, resizes, focus),
//! - a wake from work off the UI thread ([`elementium_platform::ui_wake`]: finished async
//!   requests, sync and timeline updates, call status, video frames),
//! - a deadline a system asked for with [`NextFrame`] (an animation, a notice that expires),
//! - and otherwise once every [`IDLE_FRAME`], as a backstop.
//!
//! Systems that animate call [`NextFrame::asap`] every frame they are moving; systems that
//! change something later call [`NextFrame::within`]. [`DrawWhile`] keeps frames coming while
//! an entity carries a marker component, for work that settles over a few frames.

use std::marker::PhantomData;
use std::time::Duration;

use bevy::prelude::*;
use bevy::text::EditableText;
use bevy::winit::{EventLoopProxyWrapper, UpdateMode, WinitSettings, WinitUserEvent};
use elementium_platform::ui_wake;

/// The longest the app sleeps without a frame when nothing asks for one. Only a backstop for
/// a change that forgot to wake the UI; every known source wakes it on its own.
pub const IDLE_FRAME: Duration = Duration::from_mins(1);

/// When the next frame is wanted, at the latest. Reset every frame, so a system that keeps
/// animating asks again each frame.
#[derive(Resource, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct NextFrame {
    within: Option<Duration>,
}

impl NextFrame {
    /// Draw the next frame as soon as the display allows: something is moving.
    pub fn asap(&mut self) {
        self.within(Duration::ZERO);
    }

    /// Draw a frame no later than `wait` from now: something changes then.
    pub fn within(&mut self, wait: Duration) {
        self.within = Some(self.within.map_or(wait, |held| held.min(wait)));
    }

    /// The wait asked for this frame, if any.
    #[must_use]
    pub const fn wanted(&self) -> Option<Duration> {
        self.within
    }
}

/// The update mode for a frame that asked to wait `wanted` (or nothing). Low power, so pointer
/// motion outside the window does not wake the app.
#[must_use]
pub fn update_mode(wanted: Option<Duration>) -> UpdateMode {
    UpdateMode::reactive_low_power(wanted.map_or(IDLE_FRAME, |wait| wait.min(IDLE_FRAME)))
}

/// Keeps frames coming while any entity has `C`, for multi-frame work such as touching a
/// resized panel's material on two frames running.
pub struct DrawWhile<C: Component>(PhantomData<C>);

impl<C: Component> Default for DrawWhile<C> {
    fn default() -> Self {
        Self(PhantomData)
    }
}

impl<C: Component> Plugin for DrawWhile<C> {
    fn build(&self, app: &mut App) {
        app.init_resource::<NextFrame>()
            .add_systems(PostUpdate, draw_while::<C>);
    }
}

fn draw_while<C: Component>(pending: Query<(), With<C>>, mut next: ResMut<NextFrame>) {
    if !pending.is_empty() {
        next.asap();
    }
}

/// Puts the app in reactive mode and wires up the wakes. See the module docs.
#[derive(Debug, Default, Clone, Copy)]
pub struct RedrawPlugin;

/// Set to `continuous` to draw every frame as Bevy does by default, for comparing power use.
pub const MODE_VAR: &str = "PHOTON_REDRAW";

impl Plugin for RedrawPlugin {
    fn build(&self, app: &mut App) {
        if std::env::var(MODE_VAR).is_ok_and(|mode| mode == "continuous") {
            tracing::warn!("{MODE_VAR}=continuous: drawing every frame");
            app.init_resource::<NextFrame>()
                .insert_resource(WinitSettings::game());
            return;
        }
        app.init_resource::<NextFrame>()
            .insert_resource(WinitSettings {
                focused_mode: update_mode(None),
                unfocused_mode: update_mode(None),
            })
            .add_systems(Startup, (install_wake_hook, let_time_keep_up))
            .add_systems(First, start_frame)
            .add_systems(Last, schedule_next_frame)
            .add_observer(steady_caret);
    }
}

/// Lets work off the UI thread wake the event loop. Headless apps have no event loop, and
/// their requests do nothing.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn install_wake_hook(proxy: Option<Res<EventLoopProxyWrapper>>) {
    let Some(proxy) = proxy else {
        return;
    };
    let proxy = (**proxy).clone();
    ui_wake::install(move || {
        // A closed loop means the app is exiting; nobody is left to draw.
        proxy.send_event(WinitUserEvent::WakeUp).ok();
    });
}

/// Bevy's virtual clock advances at most 250 ms a frame, so after an idle sleep it would lag
/// the wall clock and timed notices would stay up far too long. Let it keep up across the
/// longest idle sleep.
fn let_time_keep_up(time: Option<ResMut<Time<Virtual>>>) {
    if let Some(mut time) = time {
        time.set_max_delta(IDLE_FRAME.saturating_mul(2));
    }
}

fn start_frame(mut next: ResMut<NextFrame>) {
    tracing::trace!(wakes = ui_wake::wakes(), "frame");
    ui_wake::frame_started();
    *next = NextFrame::default();
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn schedule_next_frame(next: Res<NextFrame>, settings: Option<ResMut<WinitSettings>>) {
    let Some(mut settings) = settings else {
        return;
    };
    let mode = update_mode(next.wanted());
    if settings.focused_mode != mode || settings.unfocused_mode != mode {
        settings.focused_mode = mode;
        settings.unfocused_mode = mode;
    }
}

/// A blinking caret needs two frames a second for as long as a field has focus, and the
/// composer nearly always has it. A steady caret costs nothing.
// Bevy observers take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn steady_caret(added: On<Add<EditableText>>, mut fields: Query<&mut EditableText>) {
    if let Ok(mut field) = fields.get_mut(added.entity) {
        field.cursor_blink_period = Duration::MAX;
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]
    use super::*;

    #[test]
    fn the_soonest_deadline_wins() {
        let mut next = NextFrame::default();
        assert_eq!(next.wanted(), None);
        next.within(Duration::from_secs(3));
        next.within(Duration::from_secs(1));
        next.within(Duration::from_secs(2));
        assert_eq!(next.wanted(), Some(Duration::from_secs(1)));
        next.asap();
        assert_eq!(next.wanted(), Some(Duration::ZERO));
    }

    #[test]
    fn nothing_asked_waits_for_the_backstop_and_never_longer() {
        assert_eq!(
            update_mode(None),
            UpdateMode::reactive_low_power(IDLE_FRAME)
        );
        assert_eq!(
            update_mode(Some(Duration::from_mins(10))),
            UpdateMode::reactive_low_power(IDLE_FRAME)
        );
        assert_eq!(
            update_mode(Some(Duration::from_millis(250))),
            UpdateMode::reactive_low_power(Duration::from_millis(250))
        );
    }

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins).add_plugins(RedrawPlugin);
        app
    }

    #[test]
    fn a_frame_that_asks_for_nothing_sleeps_until_the_backstop() {
        let mut app = app();
        app.update();
        let settings = app.world().resource::<WinitSettings>();
        assert_eq!(settings.focused_mode, update_mode(None));
        assert_eq!(settings.unfocused_mode, update_mode(None));
    }

    #[derive(Component)]
    struct Settling;

    #[test]
    fn frames_keep_coming_while_a_marker_is_present_and_stop_after() {
        let mut app = app();
        app.add_plugins(DrawWhile::<Settling>::default());
        let marked = app.world_mut().spawn(Settling).id();
        app.update();
        assert_eq!(
            app.world().resource::<WinitSettings>().focused_mode,
            update_mode(Some(Duration::ZERO))
        );
        app.world_mut().entity_mut(marked).remove::<Settling>();
        app.update();
        assert_eq!(
            app.world().resource::<WinitSettings>().focused_mode,
            update_mode(None)
        );
    }

    #[test]
    fn a_caret_does_not_blink() {
        let mut app = app();
        let field = app.world_mut().spawn(EditableText::default()).id();
        app.update();
        let period = app
            .world()
            .get::<EditableText>(field)
            .expect("field")
            .cursor_blink_period;
        assert_eq!(period, Duration::MAX);
    }
}

//! How a room's messages arrive when it is opened: they rise a little and fade in, newest
//! first, in a quick wave up the list, like a Pharos library's cards. The animation runs only
//! while a room's first rows are arriving; the rest of the time no system here does any work.
//!
//! The clock starts when the opened room's first rows are drawn, not when it is clicked, so a
//! slow homeserver does not use up the wave on an empty list. It counts frames' time, but at
//! most [`MAX_STEP_MS`] a frame, so the hitch of building a long room's rows does not skip
//! the start of the wave. Rows rebuilt while the wave is
//! still running pick it up where it is, so a second batch of history does not flash in at
//! full strength.

use bevy::prelude::*;
use bevy::ui::Val2;
use bevy::window::RequestRedraw;

/// How long one row takes to arrive, in milliseconds.
pub const ARRIVE_MS: f32 = 380.0;
/// How much later each row up the list starts than the one below it, in milliseconds.
pub const STAGGER_MS: f32 = 45.0;
/// Rows further up than this all start together. A view holds about this many, and the rows
/// above it are out of sight, so the wave stays short however long the room's history is.
pub const MAX_WAVE: u16 = 12;
/// How far below its place a row starts, in panel pixels.
pub const RISE_PX: f32 = 20.0;

/// The most one frame moves the wave on, in milliseconds: a slow frame still moves it, a
/// hitch does not jump it.
pub const MAX_STEP_MS: f32 = 100.0;

/// How long the whole wave runs, in milliseconds.
pub const WAVE_MS: f32 = ARRIVE_MS + STAGGER_MS * 12.0;

/// When a row starts arriving: the newest (`from_bottom` 0) first.
#[must_use]
pub fn wave(from_bottom: usize) -> u16 {
    u16::try_from(from_bottom).map_or(MAX_WAVE, |index| index.min(MAX_WAVE))
}

/// How far a row in `wave` has arrived, `elapsed_ms` after the wave started: 0 before it
/// starts, 1 once it is in place, eased out in between.
#[must_use]
pub fn progress(elapsed_ms: f32, wave: u16) -> f32 {
    let linear = (f32::from(wave).mul_add(-STAGGER_MS, elapsed_ms) / ARRIVE_MS).clamp(0.0, 1.0);
    ease_out(linear)
}

/// A cubic ease out: quick to start, gentle to land.
#[must_use]
pub fn ease_out(t: f32) -> f32 {
    let rest = 1.0 - t;
    (rest * rest).mul_add(-rest, 1.0)
}

/// Where a row that has arrived `progress` of the way sits below its place, in panel pixels.
#[must_use]
pub fn offset(progress: f32) -> f32 {
    RISE_PX * (1.0 - progress)
}

/// The arrival in progress, if any.
#[derive(Resource, Debug, Default, Clone, Copy, PartialEq)]
pub struct RowsArrival {
    /// A room or thread was opened and its first rows have not been drawn yet.
    pub waiting: bool,
    /// How far the wave has run, in milliseconds, once the first rows are drawn.
    pub elapsed_ms: Option<f32>,
}

impl RowsArrival {
    /// A new list was opened: its rows arrive once there are some.
    pub const fn open(&mut self) {
        self.waiting = true;
        self.elapsed_ms = None;
    }

    /// Rows are about to be drawn. Whether they should arrive.
    pub const fn drawing(&mut self, any_rows: bool) -> bool {
        if self.waiting && any_rows {
            self.waiting = false;
            self.elapsed_ms = Some(0.0);
        }
        self.elapsed_ms.is_some()
    }

    /// Moves the wave on by a frame of `delta_ms`, and returns how far it has run.
    pub fn step(&mut self, delta_ms: f32) -> Option<f32> {
        let elapsed = self.elapsed_ms.as_mut()?;
        let now = *elapsed;
        *elapsed += delta_ms.clamp(0.0, MAX_STEP_MS);
        Some(now)
    }

    /// Whether the wave is running.
    #[must_use]
    pub const fn running(&self) -> bool {
        self.elapsed_ms.is_some()
    }
}

/// A row that is arriving, and its place in the wave.
#[derive(Component, Debug, Clone, PartialEq)]
pub struct Arrive {
    pub wave: u16,
    /// The colours drawn in the row and their full alphas, read before the row's first frame.
    colours: Option<Vec<(Entity, Paint, f32)>>,
}

impl Arrive {
    #[must_use]
    pub const fn new(wave: u16) -> Self {
        Self {
            wave,
            colours: None,
        }
    }
}

/// Which colour of an entity a row fades.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Paint {
    Text,
    Background,
    Border,
    Image,
}

/// Moves and fades the arriving rows, and ends the wave once every row is in place.
pub struct ArrivePlugin;

impl Plugin for ArrivePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<RowsArrival>().add_systems(
            PostUpdate,
            animate_arrivals
                .run_if(|arrival: Res<RowsArrival>| arrival.running())
                .before(bevy::ui::UiSystems::Prepare),
        );
    }
}

/// The colours a row fades, keyed by entity.
type Paints<'w, 's> = Query<
    'w,
    's,
    (
        Option<&'static mut TextColor>,
        Option<&'static mut BackgroundColor>,
        Option<&'static mut BorderColor>,
        Option<&'static mut ImageNode>,
    ),
>;

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn animate_arrivals(
    mut commands: Commands,
    time: Res<Time>,
    mut arrival: ResMut<RowsArrival>,
    mut rows: Query<(
        Entity,
        &mut Arrive,
        Option<&mut UiTransform>,
        Option<&mut Visibility>,
    )>,
    children: Query<&Children>,
    mut paints: Paints,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let Some(elapsed_ms) = arrival.step(time.delta_secs() * 1000.0) else {
        return;
    };
    let done = elapsed_ms >= WAVE_MS;
    for (row, mut arrive, transform, visibility) in &mut rows {
        let progress = if done {
            1.0
        } else {
            progress(elapsed_ms, arrive.wave)
        };
        let colours = arrive
            .colours
            .get_or_insert_with(|| full_colours(row, &children, &paints));
        for &(entity, paint, alpha) in colours.iter() {
            fade(&mut paints, entity, paint, alpha * progress);
        }
        // Colour emoji ignore their text colour, so a row is hidden outright until its turn.
        if let Some(mut visibility) = visibility {
            visibility.set_if_neq(if progress > 0.0 {
                Visibility::Inherited
            } else {
                Visibility::Hidden
            });
        }
        let translation = Val2::px(0.0, offset(progress));
        match transform {
            Some(mut transform) => transform.translation = translation,
            None => {
                commands.entity(row).insert(UiTransform {
                    translation,
                    ..default()
                });
            }
        }
        if done {
            commands.entity(row).remove::<Arrive>();
        }
    }
    if done {
        tracing::debug!(rows = rows.iter().len(), "timeline rows arrived");
        arrival.elapsed_ms = None;
    } else {
        redraw.write(RequestRedraw);
    }
}

/// Every colour drawn in `row` and below it, with its full alpha.
fn full_colours(
    row: Entity,
    children: &Query<&Children>,
    paints: &Paints,
) -> Vec<(Entity, Paint, f32)> {
    let mut colours = Vec::new();
    for entity in std::iter::once(row).chain(children.iter_descendants(row)) {
        let Ok((text, background, border, image)) = paints.get(entity) else {
            continue;
        };
        if let Some(text) = text {
            colours.push((entity, Paint::Text, text.0.alpha()));
        }
        if let Some(background) = background {
            colours.push((entity, Paint::Background, background.0.alpha()));
        }
        if let Some(border) = border {
            colours.push((entity, Paint::Border, border.top.alpha()));
        }
        if let Some(image) = image {
            colours.push((entity, Paint::Image, image.color.alpha()));
        }
    }
    colours
}

fn fade(paints: &mut Paints, entity: Entity, paint: Paint, alpha: f32) {
    let Ok((text, background, border, image)) = paints.get_mut(entity) else {
        return;
    };
    match paint {
        Paint::Text => {
            if let Some(mut text) = text {
                text.0.set_alpha(alpha);
            }
        }
        Paint::Background => {
            if let Some(mut background) = background {
                background.0.set_alpha(alpha);
            }
        }
        Paint::Border => {
            if let Some(mut border) = border {
                let colour = border.top.with_alpha(alpha);
                border.set_all(colour);
            }
        }
        Paint::Image => {
            if let Some(mut image) = image {
                image.color.set_alpha(alpha);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_row_goes_first_and_the_wave_stops_growing_past_a_view() {
        assert_eq!(wave(0), 0);
        assert_eq!(wave(3), 3);
        assert_eq!(wave(usize::from(MAX_WAVE) + 40), MAX_WAVE);
    }

    #[test]
    fn a_row_waits_for_its_turn_then_lands_in_place() {
        assert!(progress(STAGGER_MS * 2.0, 2).abs() < f32::EPSILON);
        let midway = progress(STAGGER_MS.mul_add(2.0, ARRIVE_MS / 2.0), 2);
        assert!(midway > 0.5 && midway < 1.0, "{midway}");
        assert!((progress(STAGGER_MS.mul_add(2.0, ARRIVE_MS), 2) - 1.0).abs() < f32::EPSILON);
        assert!((offset(0.0) - RISE_PX).abs() < f32::EPSILON);
        assert!(offset(1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn every_row_is_in_place_once_the_wave_has_run() {
        assert!(
            (WAVE_MS - STAGGER_MS.mul_add(f32::from(MAX_WAVE), ARRIVE_MS)).abs() < f32::EPSILON
        );
        assert!((progress(WAVE_MS, MAX_WAVE) - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn the_wave_starts_with_the_first_rows_not_the_click() {
        let mut arrival = RowsArrival::default();
        assert!(!arrival.drawing(true), "no room was opened");
        arrival.open();
        assert!(!arrival.drawing(false), "still loading");
        assert!(arrival.drawing(true));
        assert_eq!(
            arrival.step(10.0),
            Some(0.0),
            "the first frame shows the wave's start"
        );
        assert!(arrival.drawing(true), "a second batch joins the wave");
        assert_eq!(arrival.elapsed_ms, Some(10.0));
    }

    #[test]
    fn a_slow_frame_moves_the_wave_on_no_more_than_a_quick_one() {
        let mut arrival = RowsArrival {
            elapsed_ms: Some(0.0),
            ..RowsArrival::default()
        };
        arrival.step(2_000.0);
        assert_eq!(arrival.elapsed_ms, Some(MAX_STEP_MS));
    }

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_message::<RequestRedraw>()
            .add_plugins(ArrivePlugin);
        app
    }

    fn alpha(app: &App, entity: Entity) -> f32 {
        app.world()
            .get::<TextColor>(entity)
            .map_or(f32::NAN, |text| text.0.alpha())
    }

    fn translation(app: &App, row: Entity) -> Option<Val2> {
        app.world()
            .get::<UiTransform>(row)
            .map(|transform| transform.translation)
    }

    #[test]
    fn an_arriving_row_starts_hidden_and_ends_at_its_own_colours() {
        let mut app = app();
        let text = app
            .world_mut()
            .spawn(TextColor(Color::WHITE.with_alpha(0.8)))
            .id();
        let row = app
            .world_mut()
            .spawn((Arrive::new(0), Visibility::Inherited))
            .add_child(text)
            .id();
        app.world_mut().resource_mut::<RowsArrival>().elapsed_ms = Some(0.0);
        app.update();
        assert!(alpha(&app, text) < 0.1, "faded on its first frame");
        assert_eq!(app.world().get(row), Some(&Visibility::Hidden), "emoji too");
        let offset = translation(&app, row);
        assert!(
            offset.is_some_and(|offset| offset.y != Val::Px(0.0)),
            "{offset:?}"
        );

        app.world_mut().resource_mut::<RowsArrival>().elapsed_ms = Some(WAVE_MS);
        app.update();
        assert!((alpha(&app, text) - 0.8).abs() < 1e-5);
        assert_eq!(translation(&app, row), Some(Val2::px(0.0, 0.0)));
        assert!(app.world().get::<Arrive>(row).is_none());
        assert_eq!(app.world().get(row), Some(&Visibility::Inherited));
        assert!(!app.world().resource::<RowsArrival>().running());
    }

    #[test]
    fn nothing_runs_once_the_wave_is_over() {
        let mut app = app();
        let text = app.world_mut().spawn(TextColor(Color::WHITE)).id();
        app.world_mut().spawn(Arrive::new(0)).add_child(text);
        app.update();
        assert!(
            (alpha(&app, text) - 1.0).abs() < f32::EPSILON,
            "no wave, no fade"
        );
    }
}

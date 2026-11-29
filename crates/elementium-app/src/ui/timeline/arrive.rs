//! How messages arrive: a row the reader has not seen in this list yet rises a little and
//! fades in, like a Pharos library's cards. Opening a room fades its visible rows in together,
//! whether they came from the homeserver or were already loaded; after that, each message
//! fades in as it is received. Only rows in view animate: the rest are simply there.
//!
//! The systems here run only while some row is arriving; the rest of the time they do no work.

use bevy::prelude::*;
use bevy::ui::{UiSystems, Val2};
use bevy::window::RequestRedraw;

/// How long a row takes to arrive, in milliseconds.
pub const ARRIVE_MS: f32 = 380.0;
/// How far below its place a row starts, in panel pixels.
pub const RISE_PX: f32 = 20.0;
/// The most one frame moves an arrival on, in milliseconds: a slow frame still moves it, the
/// hitch of building a long room's rows does not jump it.
pub const MAX_STEP_MS: f32 = 100.0;

/// How far a row has arrived `elapsed_ms` after it started: 0 to 1, eased out.
#[must_use]
pub fn progress(elapsed_ms: f32) -> f32 {
    ease_out((elapsed_ms / ARRIVE_MS).clamp(0.0, 1.0))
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

/// Whether a row spanning `row` (top, bottom) shows in a view spanning `view`, in the same
/// units.
#[must_use]
pub fn in_view(row: (f32, f32), view: (f32, f32)) -> bool {
    row.1 > view.0 && row.0 < view.1
}

/// A row that is arriving.
#[derive(Component, Debug, Clone, PartialEq)]
pub struct Arrive {
    /// The row's key in its list, so a rebuild can carry the arrival on.
    pub key: String,
    /// How long it has been arriving, in milliseconds.
    pub elapsed_ms: f32,
    /// The colours drawn in the row and their full alphas, read before its first frame.
    colours: Option<Vec<(Entity, Paint, f32)>>,
    /// Whether it has been laid out and found in view.
    seen: bool,
}

impl Arrive {
    /// A row that starts arriving now.
    #[must_use]
    pub const fn new(key: String) -> Self {
        Self::resumed(key, 0.0)
    }

    /// A row rebuilt `elapsed_ms` into its arrival: it carries on from there.
    #[must_use]
    pub const fn resumed(key: String, elapsed_ms: f32) -> Self {
        Self {
            key,
            elapsed_ms,
            colours: None,
            seen: false,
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

/// Moves and fades the arriving rows.
pub struct ArrivePlugin;

impl Plugin for ArrivePlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            PostUpdate,
            (
                // Before layout, so a new row's first frame is already faded and lowered.
                start_arrivals.before(UiSystems::Prepare),
                // After layout, to know which rows are in view.
                animate_arrivals.after(UiSystems::Layout),
            )
                .chain()
                .run_if(any_with_component::<Arrive>),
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

/// Fades and lowers each new row to where its arrival is.
fn start_arrivals(
    mut commands: Commands,
    mut rows: Query<(Entity, &mut Arrive), Added<Arrive>>,
    children: Query<&Children>,
    mut paints: Paints,
) {
    for (row, mut arrive) in &mut rows {
        let progress = progress(arrive.elapsed_ms);
        let colours = full_colours(row, &children, &paints);
        paint(&mut paints, &colours, progress);
        arrive.colours = Some(colours);
        commands.entity(row).insert(UiTransform {
            translation: Val2::px(0.0, offset(progress)),
            ..default()
        });
        // Colour emoji ignore their text colour, and the new row has not been laid out yet:
        // it stays hidden for this one frame rather than show its emoji in the wrong place.
        if progress <= 0.0 {
            commands.entity(row).insert(Visibility::Hidden);
        }
    }
}

/// The rows' places on screen and the views they scroll in.
type Placed<'w, 's> = Query<
    'w,
    's,
    (
        &'static ComputedNode,
        &'static UiGlobalTransform,
        Option<&'static ChildOf>,
    ),
>;

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn animate_arrivals(
    mut commands: Commands,
    time: Res<Time>,
    mut rows: Query<(Entity, &mut Arrive, Option<&mut UiTransform>)>,
    placed: Placed,
    mut paints: Paints,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let step = (time.delta_secs() * 1000.0).clamp(0.0, MAX_STEP_MS);
    let mut moving = false;
    for (row, mut arrive, transform) in &mut rows {
        if !arrive.seen {
            arrive.seen = true;
            commands.entity(row).insert(Visibility::Inherited);
            // Out of view, it is simply there: nothing animates where no one is looking.
            if !shows(row, &placed) {
                arrive.elapsed_ms = ARRIVE_MS;
            }
        }
        let progress = progress(arrive.elapsed_ms);
        if let Some(colours) = &arrive.colours {
            paint(&mut paints, colours, progress);
        }
        let translation = Val2::px(0.0, offset(progress));
        // The transform `start_arrivals` gives a new row lands only after this frame's commands.
        match transform {
            Some(mut transform) => transform.translation = translation,
            None => {
                commands.entity(row).insert(UiTransform {
                    translation,
                    ..default()
                });
            }
        }
        if arrive.elapsed_ms >= ARRIVE_MS {
            commands.entity(row).remove::<Arrive>();
        } else {
            arrive.elapsed_ms += step;
            moving = true;
        }
    }
    if moving {
        redraw.write(RequestRedraw);
    }
}

/// Whether `row` shows in the view of the list it is in. A row with no list shows.
fn shows(row: Entity, placed: &Placed) -> bool {
    let Ok((node, transform, parent)) = placed.get(row) else {
        return true;
    };
    let Some(Ok((view, view_transform, _))) = parent.map(|parent| placed.get(parent.parent()))
    else {
        return true;
    };
    in_view(span(node, transform), span(view, view_transform))
}

/// A node's top and bottom on screen, in physical pixels.
fn span(node: &ComputedNode, transform: &UiGlobalTransform) -> (f32, f32) {
    let half = node.size.y / 2.0;
    let centre = transform.translation.y;
    (centre - half, centre + half)
}

fn paint(paints: &mut Paints, colours: &[(Entity, Paint, f32)], progress: f32) {
    for &(entity, paint, alpha) in colours {
        fade(paints, entity, paint, alpha * progress);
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
    fn a_row_rises_from_below_and_lands_in_place() {
        assert!(progress(0.0).abs() < f32::EPSILON);
        let midway = progress(ARRIVE_MS / 2.0);
        assert!(midway > 0.5 && midway < 1.0, "{midway}");
        assert!((progress(ARRIVE_MS) - 1.0).abs() < f32::EPSILON);
        assert!((progress(ARRIVE_MS * 3.0) - 1.0).abs() < f32::EPSILON);
        assert!((offset(0.0) - RISE_PX).abs() < f32::EPSILON);
        assert!(offset(1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn a_row_shows_when_any_of_it_is_in_the_view() {
        let view = (100.0, 500.0);
        assert!(in_view((450.0, 550.0), view), "half in at the bottom");
        assert!(in_view((50.0, 150.0), view), "half in at the top");
        assert!(!in_view((500.0, 560.0), view), "just below");
        assert!(!in_view((0.0, 100.0), view), "just above");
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

    /// A row of text at `top`, 40 high, in a list showing 0 to 400.
    fn spawn_row(app: &mut App, top: f32, arrive: Arrive) -> (Entity, Entity) {
        let list = app
            .world_mut()
            .spawn((
                ComputedNode {
                    size: Vec2::new(800.0, 400.0),
                    ..default()
                },
                UiGlobalTransform::from_translation(Vec2::new(400.0, 200.0)),
            ))
            .id();
        let text = app
            .world_mut()
            .spawn(TextColor(Color::WHITE.with_alpha(0.8)))
            .id();
        let row = app
            .world_mut()
            .spawn((
                arrive,
                ComputedNode {
                    size: Vec2::new(800.0, 40.0),
                    ..default()
                },
                UiGlobalTransform::from_translation(Vec2::new(400.0, top + 20.0)),
                ChildOf(list),
            ))
            .add_child(text)
            .id();
        (row, text)
    }

    #[test]
    fn a_row_in_view_starts_hidden_and_lowered_then_ends_at_its_own_colours() {
        let mut app = app();
        let (row, text) = spawn_row(&mut app, 300.0, Arrive::new("a".to_owned()));
        app.update();
        assert!(alpha(&app, text) < 0.1, "faded on its first frame");
        assert_eq!(
            app.world().get(row),
            Some(&Visibility::Inherited),
            "shown from its next"
        );
        let lowered = translation(&app, row);
        assert!(
            lowered.is_some_and(|offset| offset.y != Val::Px(0.0)),
            "{lowered:?}"
        );
        assert!(app.world().get::<Arrive>(row).is_some(), "still arriving");

        if let Some(mut arrive) = app.world_mut().get_mut::<Arrive>(row) {
            arrive.elapsed_ms = ARRIVE_MS;
        }
        app.update();
        assert!((alpha(&app, text) - 0.8).abs() < 1e-5);
        assert_eq!(translation(&app, row), Some(Val2::px(0.0, 0.0)));
        assert!(app.world().get::<Arrive>(row).is_none());
    }

    #[test]
    fn a_row_out_of_view_is_simply_there() {
        let mut app = app();
        let (row, text) = spawn_row(&mut app, 900.0, Arrive::new("old".to_owned()));
        app.update();
        assert!((alpha(&app, text) - 0.8).abs() < 1e-5);
        assert_eq!(translation(&app, row), Some(Val2::px(0.0, 0.0)));
        assert!(app.world().get::<Arrive>(row).is_none());
    }

    #[test]
    fn a_rebuilt_row_carries_on_where_it_was() {
        let mut app = app();
        let (_, text) = spawn_row(
            &mut app,
            300.0,
            Arrive::resumed("a".to_owned(), ARRIVE_MS / 2.0),
        );
        app.update();
        let alpha = alpha(&app, text);
        assert!(alpha > 0.4 && alpha < 0.8, "{alpha}");
    }

    #[test]
    fn rows_that_are_not_arriving_are_left_alone() {
        let mut app = app();
        let text = app.world_mut().spawn(TextColor(Color::WHITE)).id();
        app.update();
        assert!((alpha(&app, text) - 1.0).abs() < f32::EPSILON);
    }
}

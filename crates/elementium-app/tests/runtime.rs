//! A future spawned through the bridge delivers its result into the Bevy world.
#![cfg(not(target_arch = "wasm32"))]

use std::time::{Duration, Instant};

use bevy::prelude::*;
use elementium_app::runtime::{AsyncBridge, RuntimePlugin};

#[derive(Resource, Default)]
struct Answer(Option<u32>);

fn app() -> App {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, RuntimePlugin))
        .init_resource::<Answer>();
    app
}

#[test]
fn spawned_result_arrives_after_update() {
    let mut app = app();
    app.world().resource::<AsyncBridge>().spawn(
        async {
            tokio::time::sleep(Duration::from_millis(20)).await;
            42_u32
        },
        |value, world| world.resource_mut::<Answer>().0 = Some(value),
    );

    // Bounded: the test can never hang.
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.world().resource::<Answer>().0.is_none() && Instant::now() < deadline {
        app.update();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(app.world().resource::<Answer>().0, Some(42));
}

#[test]
fn result_does_not_arrive_before_update() {
    let app = app();
    app.world()
        .resource::<AsyncBridge>()
        .spawn(async { 7_u32 }, |value, world| {
            world.resource_mut::<Answer>().0 = Some(value);
        });
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(app.world().resource::<Answer>().0, None);
}

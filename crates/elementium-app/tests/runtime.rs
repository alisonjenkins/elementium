//! A future spawned through the bridge delivers its result into the Bevy world.
#![cfg(not(target_arch = "wasm32"))]
#![allow(clippy::unwrap_used)]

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

#[test]
fn line_server_answers_each_line_on_its_own_connection() {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpStream;
    use std::sync::Arc;

    let app = app();
    let handler: elementium_app::platform::LineHandler =
        Arc::new(|line| Box::pin(async move { format!("echo:{line}") }));
    let addr = app
        .world()
        .resource::<AsyncBridge>()
        .serve_lines("127.0.0.1:0".parse().unwrap(), handler)
        .unwrap();

    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    for word in ["one", "two"] {
        writeln!(stream, "{word}").unwrap();
        let mut reply = String::new();
        reader.read_line(&mut reply).unwrap();
        assert_eq!(reply, format!("echo:{word}\n"));
    }
}

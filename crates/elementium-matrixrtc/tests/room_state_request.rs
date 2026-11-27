#![allow(clippy::expect_used)]
//! The request that reads a room's whole state, which the participants feed polls.

use elementium_matrixrtc::http::Method;
use elementium_matrixrtc::membership_send::room_state_request;

#[test]
fn reads_the_room_state_authenticated_with_the_room_id_escaped() {
    let request = room_state_request("https://hs.example.test/", "!room:example.test");

    assert_eq!(request.method, Method::Get);
    assert!(request.authenticated);
    assert!(request.body.is_none());
    assert_eq!(
        request.url,
        "https://hs.example.test/_matrix/client/v3/rooms/%21room%3Aexample.test/state"
    );
}

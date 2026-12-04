//! A join after an unclean exit must reach peers as a new arrival, or they never send keys.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use std::collections::VecDeque;
use std::sync::Mutex;

use elementium_app::call::session::{HttpMembership, MembershipPort, SentJoin};
use elementium_matrixrtc::http::{HttpError, HttpPort, HttpRequest, HttpResponse, Method};
use serde_json::{Value, json};

struct Scripted {
    answers: Mutex<VecDeque<Result<HttpResponse, HttpError>>>,
    sent: Mutex<Vec<HttpRequest>>,
}

impl Scripted {
    fn new(answers: Vec<Result<HttpResponse, HttpError>>) -> Self {
        Self {
            answers: Mutex::new(answers.into()),
            sent: Mutex::new(Vec::new()),
        }
    }

    fn sent(&self) -> Vec<HttpRequest> {
        self.sent.lock().unwrap().clone()
    }
}

impl HttpPort for Scripted {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, HttpError> {
        self.sent.lock().unwrap().push(request);
        self.answers
            .lock()
            .unwrap()
            .pop_front()
            .expect("a scripted answer for every request")
    }
}

fn answer(status: u16, body: &Value) -> HttpResponse {
    HttpResponse {
        status,
        body: serde_json::to_vec(body).unwrap(),
    }
}

fn event(id: &str) -> HttpResponse {
    answer(200, &json!({ "event_id": id }))
}

fn membership(port: Scripted) -> HttpMembership<Scripted> {
    HttpMembership {
        port,
        homeserver: "https://hs.example.org".to_owned(),
        room_id: "!call:example.org".to_owned(),
        user_id: "@alice:example.org".to_owned(),
        device_id: "ALICEDEV".to_owned(),
        livekit_service_url: "https://sfu.example.org".to_owned(),
        livekit_alias: "!call:example.org".to_owned(),
        intent: "video".to_owned(),
        expires_ms: 14_400_000,
        sent: SentJoin::default(),
    }
}

fn kinds(sent: &[HttpRequest]) -> Vec<(Method, bool)> {
    sent.iter()
        .map(|r| {
            let empty = r
                .body
                .as_ref()
                .is_some_and(|b| b.as_object().is_some_and(serde_json::Map::is_empty));
            (r.method, empty)
        })
        .collect()
}

#[tokio::test]
async fn a_join_after_an_unclean_exit_leaves_the_old_membership_first() {
    let membership = membership(Scripted::new(vec![
        Ok(answer(
            200,
            &json!({ "application": "m.call", "device_id": "ALICEDEV" }),
        )),
        Ok(event("$LEAVE")),
        Ok(event("$JOIN")),
    ]));

    membership.send_join().await.unwrap();

    assert_eq!(
        kinds(&membership.port.sent()),
        vec![
            (Method::Get, false),
            (Method::Put, true),
            (Method::Put, false)
        ],
        "read, leave, then join"
    );
}

#[tokio::test]
async fn a_clean_join_sends_only_the_join() {
    let membership = membership(Scripted::new(vec![
        Ok(answer(200, &json!({}))),
        Ok(event("$JOIN")),
    ]));

    membership.send_join().await.unwrap();

    assert_eq!(
        kinds(&membership.port.sent()),
        vec![(Method::Get, false), (Method::Put, false)]
    );
}

#[tokio::test]
async fn a_failed_read_does_not_stop_the_join() {
    let membership = membership(Scripted::new(vec![
        Err(HttpError {
            host: "hs.example.org".to_owned(),
            reason: "reset".to_owned(),
        }),
        Ok(event("$JOIN")),
    ]));

    membership.send_join().await.unwrap();

    assert_eq!(
        kinds(&membership.port.sent()),
        vec![(Method::Get, false), (Method::Put, false)]
    );
}

fn put_body(request: &HttpRequest) -> &Value {
    assert_eq!(request.method, Method::Put);
    request.body.as_ref().expect("a PUT has a body")
}

/// A renewal keeps the join's time, so the others see the same join, and moves `expires` on
/// by one lifetime, so the homeserver does not drop it as a repeat of the join.
#[tokio::test]
async fn a_renewal_keeps_the_join_time_and_moves_the_expiry_on() {
    let membership = membership(Scripted::new(vec![
        Ok(answer(404, &json!({ "errcode": "M_NOT_FOUND" }))),
        Ok(event("$JOIN")),
        Ok(answer(
            200,
            &json!({ "event_id": "$JOIN", "origin_server_ts": 1_700_000_000_000_u64, "content": {} }),
        )),
        Ok(event("$RENEW1")),
        Ok(event("$RENEW2")),
    ]));
    assert_eq!(
        membership.lifetime(),
        Some(std::time::Duration::from_hours(4))
    );

    membership.send_join().await.unwrap();
    membership.send_renewal().await.unwrap();
    membership.send_renewal().await.unwrap();

    let sent = membership.port.sent();
    assert_eq!(
        sent.len(),
        5,
        "read, join, read the join once, two renewals"
    );
    let join = put_body(&sent[1]);
    assert!(join.get("created_ts").is_none());
    assert_eq!(sent[2].method, Method::Get);
    assert!(sent[2].url.ends_with("/event/%24JOIN"), "{}", sent[2].url);
    for (renewal, expires) in [(&sent[3], 28_800_000_u64), (&sent[4], 43_200_000)] {
        assert_eq!(renewal.url, sent[1].url, "the same state key");
        let body = put_body(renewal);
        assert_eq!(body["created_ts"], json!(1_700_000_000_000_u64));
        assert_eq!(body["expires"], json!(expires));
        assert_eq!(body["membershipID"], join["membershipID"]);
    }
}

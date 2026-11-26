//! Shared test helpers: fixture loading and a scripted fake `HttpPort`.
#![allow(
    dead_code,
    clippy::panic,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unnecessary_wraps
)]

use elementium_matrixrtc::http::{HttpError, HttpPort, HttpRequest, HttpResponse};
use elementium_matrixrtc::to_device::{ToDeviceError, ToDeviceMessage, ToDevicePort};
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::Mutex;

/// Entry `index` of a captured Element Call 0.29.0 participant file (`a` or `b`).
pub fn entry(participant: &str, index: usize) -> Value {
    let path = format!(
        "{}/tests/fixtures/element-call-0.29.0-participant-{participant}.json",
        env!("CARGO_MANIFEST_DIR")
    );
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {path}: {e}"));
    let mut file: Value = serde_json::from_str(&text).unwrap_or_else(|e| panic!("parse: {e}"));
    file["entries"][index].take()
}

pub fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap();
            out.push(u8::from_str_radix(hex, 16).unwrap());
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap()
}

/// Replays scripted responses and records every request.
pub struct FakePort {
    script: Mutex<VecDeque<Result<HttpResponse, HttpError>>>,
    pub requests: Mutex<Vec<HttpRequest>>,
}

impl FakePort {
    pub fn new(script: Vec<Result<HttpResponse, HttpError>>) -> Self {
        Self {
            script: Mutex::new(script.into()),
            requests: Mutex::new(Vec::new()),
        }
    }

    pub fn ok_event(event_id: &str) -> Result<HttpResponse, HttpError> {
        Ok(HttpResponse {
            status: 200,
            body: serde_json::to_vec(&serde_json::json!({ "event_id": event_id })).unwrap(),
        })
    }

    pub fn recorded(&self) -> Vec<HttpRequest> {
        self.requests.lock().unwrap().clone()
    }
}

/// Records every to-device message; devices listed in `fail_for` are refused.
pub struct FakeToDevice {
    pub messages: Mutex<Vec<ToDeviceMessage>>,
    pub fail_for: Vec<String>,
}

impl FakeToDevice {
    pub fn new(fail_for: &[&str]) -> Self {
        Self {
            messages: Mutex::new(Vec::new()),
            fail_for: fail_for.iter().map(|s| (*s).to_string()).collect(),
        }
    }

    pub fn recorded(&self) -> Vec<ToDeviceMessage> {
        self.messages.lock().unwrap().clone()
    }
}

impl ToDevicePort for FakeToDevice {
    async fn send(&self, message: ToDeviceMessage) -> Result<(), ToDeviceError> {
        if self.fail_for.contains(&message.device_id) {
            return Err(ToDeviceError {
                reason: "no olm session".into(),
            });
        }
        self.messages.lock().unwrap().push(message);
        Ok(())
    }
}

impl HttpPort for FakePort {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, HttpError> {
        self.requests.lock().unwrap().push(request);
        self.script
            .lock()
            .unwrap()
            .pop_front()
            .expect("script exhausted")
    }
}

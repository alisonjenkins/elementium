//! A media-constraints tree as plain Rust, so what a request asks the browser for can be
//! built and checked natively. The wasm32 code turns it into the JS object `getUserMedia` and
//! `getDisplayMedia` take.

/// One node of a `MediaTrackConstraints`-shaped value.
#[derive(Debug, Clone, PartialEq)]
pub enum Constraint {
    Bool(bool),
    Number(f64),
    Text(String),
    /// An object; keys keep their order.
    Map(Vec<(&'static str, Self)>),
}

impl Constraint {
    /// The value under `key`, when this is a [`Constraint::Map`] that has it.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&Self> {
        match self {
            Self::Map(entries) => entries
                .iter()
                .find_map(|(name, value)| (*name == key).then_some(value)),
            _ => None,
        }
    }

    /// `{ exact: value }`, which makes the browser fail rather than substitute another device.
    #[must_use]
    pub fn exact(value: &str) -> Self {
        Self::Map(vec![("exact", Self::Text(value.to_owned()))])
    }

    /// `{ ideal: value }`, a preference the browser may miss.
    #[must_use]
    pub fn ideal(value: f64) -> Self {
        Self::Map(vec![("ideal", Self::Number(value))])
    }
}

/// What to ask for: either side may be absent.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct StreamRequest {
    pub audio: Option<Constraint>,
    pub video: Option<Constraint>,
}

#[cfg(target_arch = "wasm32")]
mod js {
    use js_sys::{Object, Reflect};
    use wasm_bindgen::JsValue;

    use super::Constraint;

    impl Constraint {
        /// The JS value for this node.
        #[must_use]
        pub fn to_js(&self) -> JsValue {
            match self {
                Self::Bool(value) => JsValue::from_bool(*value),
                Self::Number(value) => JsValue::from_f64(*value),
                Self::Text(value) => JsValue::from_str(value),
                Self::Map(entries) => {
                    let object = Object::new();
                    for (key, value) in entries {
                        // Setting a plain property on a fresh object cannot fail.
                        let _ = Reflect::set(&object, &JsValue::from_str(key), &value.to_js());
                    }
                    object.into()
                }
            }
        }
    }
}

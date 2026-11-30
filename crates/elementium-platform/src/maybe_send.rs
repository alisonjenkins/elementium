//! `Send` on native targets, nothing on `wasm32`.
//!
//! Browser handles (`JsValue` and friends) are not `Send`, so a trait whose futures must be
//! `Send` natively cannot also be implemented on the web. One alias on each side of the
//! `cfg` keeps a single trait definition instead of two.

use std::future::Future;
use std::pin::Pin;

/// Bound for values that cross threads natively, and for nothing on `wasm32`.
#[cfg(not(target_arch = "wasm32"))]
pub trait MaybeSend: Send {}
#[cfg(not(target_arch = "wasm32"))]
impl<T: Send + ?Sized> MaybeSend for T {}

#[cfg(target_arch = "wasm32")]
pub trait MaybeSend {}
#[cfg(target_arch = "wasm32")]
impl<T: ?Sized> MaybeSend for T {}

/// Bound for values shared across threads natively, and for nothing on `wasm32`.
#[cfg(not(target_arch = "wasm32"))]
pub trait MaybeSync: Sync {}
#[cfg(not(target_arch = "wasm32"))]
impl<T: Sync + ?Sized> MaybeSync for T {}

#[cfg(target_arch = "wasm32")]
pub trait MaybeSync {}
#[cfg(target_arch = "wasm32")]
impl<T: ?Sized> MaybeSync for T {}

/// The future every async trait method returns.
///
/// Boxed so each trait stays object-safe and `PlatformBackends` can hold `dyn` backends;
/// `Send` natively, not on `wasm32` (contract rule 4). A `dyn Future + MaybeSend` is not
/// expressible (only one non-auto trait per `dyn`), hence the `cfg` on the alias itself.
#[cfg(not(target_arch = "wasm32"))]
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
#[cfg(target_arch = "wasm32")]
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;

/// A one-shot callback, `Send` natively. Used for capture-stop closures.
#[cfg(not(target_arch = "wasm32"))]
pub type BoxFnOnce<R> = Box<dyn FnOnce() -> R + Send>;
#[cfg(target_arch = "wasm32")]
pub type BoxFnOnce<R> = Box<dyn FnOnce() -> R>;

/// A shared callback that receives items of type `T`: frames, events.
#[cfg(not(target_arch = "wasm32"))]
pub type Sink<T> = std::sync::Arc<dyn Fn(T) + Send + Sync>;
#[cfg(target_arch = "wasm32")]
pub type Sink<T> = std::rc::Rc<dyn Fn(T)>;

/// A value kept alive only for its `Drop`, such as a subscription guard. `Send + Sync` natively.
#[cfg(not(target_arch = "wasm32"))]
pub type BoxAny = Box<dyn std::any::Any + Send + Sync>;
#[cfg(target_arch = "wasm32")]
pub type BoxAny = Box<dyn std::any::Any>;

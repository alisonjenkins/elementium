//! The web secret store against a real `IndexedDB`: run with
//! `cargo test -p elementium-web --target wasm32-unknown-unknown` (headless browser).
#![cfg(target_arch = "wasm32")]
// Browser futures are not `Send`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::future_not_send)]

use elementium_platform::{
    SecretDeleteError, SecretGetError, SecretSetError, SecretStore, SecretStoreKind, SecretValue,
};
use elementium_web::secret::{CreateError, HEADER_KEY, HEADER_STORE, UnlockError, WebSecretStore};
use elementium_web::wrap::KdfParams;
use idb::{Factory, TransactionMode};
use js_sys::Uint8Array;
use wasm_bindgen::JsValue;
use wasm_bindgen_test::{wasm_bindgen_test, wasm_bindgen_test_configure};

wasm_bindgen_test_configure!(run_in_browser);

const PASSPHRASE: &str = "correct horse battery staple";

// The cheapest cost Argon2 allows: these tests check behaviour, not hardness.
fn cheap() -> KdfParams {
    KdfParams::new(8, 1, 1).unwrap()
}

fn fresh_name(test: &str) -> String {
    format!("elementium-test-{test}-{}", js_sys::Math::random())
}

async fn destroy(name: &str) {
    Factory::new().unwrap().delete(name).unwrap().await.unwrap();
}

async fn overwrite_header(name: &str, bytes: &[u8]) {
    let mut open = Factory::new().unwrap().open(name, None).unwrap();
    open.on_upgrade_needed(|_| {});
    let db = open.await.unwrap();
    let tx = db
        .transaction(&[HEADER_STORE], TransactionMode::ReadWrite)
        .unwrap();
    let store = tx.object_store(HEADER_STORE).unwrap();
    store
        .put(
            &Uint8Array::from(bytes),
            Some(&JsValue::from_str(HEADER_KEY)),
        )
        .unwrap()
        .await
        .unwrap();
    tx.commit().unwrap().await.unwrap();
    db.close();
}

#[wasm_bindgen_test]
async fn round_trip_with_the_right_passphrase_after_reopening() {
    let name = fresh_name("round-trip");
    let store = WebSecretStore::create(&name, PASSPHRASE, cheap())
        .await
        .unwrap();
    assert_eq!(store.kind(), SecretStoreKind::PassphraseWrapped);
    store
        .set("access_token", SecretValue::new(b"syt_abc".to_vec()))
        .await
        .unwrap();
    drop(store);

    let reopened = WebSecretStore::unlock(&name, PASSPHRASE).await.unwrap();
    let got = reopened.get("access_token").await.unwrap();
    assert_eq!(got.expose(), b"syt_abc");
    // An open connection blocks deleting the database.
    drop(reopened);
    destroy(&name).await;
}

#[wasm_bindgen_test]
async fn wrong_passphrase_is_refused_and_named_as_such() {
    let name = fresh_name("wrong");
    drop(
        WebSecretStore::create(&name, PASSPHRASE, cheap())
            .await
            .unwrap(),
    );
    let err = WebSecretStore::unlock(&name, "not the passphrase")
        .await
        .unwrap_err();
    assert!(matches!(err, UnlockError::WrongPassphrase), "{err:?}");
    destroy(&name).await;
}

#[wasm_bindgen_test]
async fn unlocking_a_database_with_no_store_reports_missing() {
    let name = fresh_name("missing");
    let err = WebSecretStore::unlock(&name, PASSPHRASE).await.unwrap_err();
    assert!(matches!(err, UnlockError::Missing { .. }), "{err:?}");
    destroy(&name).await;
}

#[wasm_bindgen_test]
async fn a_damaged_header_reports_corrupt_not_wrong_passphrase() {
    let name = fresh_name("corrupt");
    drop(
        WebSecretStore::create(&name, PASSPHRASE, cheap())
            .await
            .unwrap(),
    );
    overwrite_header(&name, b"garbage").await;
    let err = WebSecretStore::unlock(&name, PASSPHRASE).await.unwrap_err();
    assert!(matches!(err, UnlockError::Corrupt { .. }), "{err:?}");
    destroy(&name).await;
}

#[wasm_bindgen_test]
async fn create_does_not_overwrite_an_existing_store() {
    let name = fresh_name("exists");
    drop(
        WebSecretStore::create(&name, PASSPHRASE, cheap())
            .await
            .unwrap(),
    );
    let err = WebSecretStore::create(&name, "another", cheap())
        .await
        .unwrap_err();
    assert!(matches!(err, CreateError::AlreadyExists { .. }), "{err:?}");
    WebSecretStore::unlock(&name, PASSPHRASE).await.unwrap();
    destroy(&name).await;
}

#[wasm_bindgen_test]
async fn missing_key_and_delete_follow_the_trait_contract() {
    let name = fresh_name("contract");
    let store = WebSecretStore::create(&name, PASSPHRASE, cheap())
        .await
        .unwrap();
    assert!(matches!(
        store.get("absent").await.unwrap_err(),
        SecretGetError::NotFound { .. }
    ));
    assert!(matches!(
        store.delete("absent").await.unwrap_err(),
        SecretDeleteError::NotFound { .. }
    ));
    store
        .set("k", SecretValue::new(b"v".to_vec()))
        .await
        .unwrap();
    store.delete("k").await.unwrap();
    assert!(matches!(
        store.get("k").await.unwrap_err(),
        SecretGetError::NotFound { .. }
    ));
    let too_big = SecretValue::new(vec![0; 1024 * 1024]);
    assert!(matches!(
        store.set("big", too_big).await.unwrap_err(),
        SecretSetError::TooLarge { .. }
    ));
    drop(store);
    destroy(&name).await;
}

#[wasm_bindgen_test]
async fn stored_bytes_do_not_contain_the_secret() {
    let name = fresh_name("opaque");
    let store = WebSecretStore::create(&name, PASSPHRASE, cheap())
        .await
        .unwrap();
    store
        .set("k", SecretValue::new(b"plaintext-marker-value".to_vec()))
        .await
        .unwrap();
    drop(store);

    let db = Factory::new()
        .unwrap()
        .open(&name, None)
        .unwrap()
        .await
        .unwrap();
    let tx = db
        .transaction(&["secrets"], TransactionMode::ReadOnly)
        .unwrap();
    let raw = tx
        .object_store("secrets")
        .unwrap()
        .get(JsValue::from_str("k"))
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    let raw = Uint8Array::new(&raw).to_vec();
    assert!(
        !raw.windows(b"plaintext-marker".len())
            .any(|w| w == b"plaintext-marker")
    );
    db.close();
    destroy(&name).await;
}

#[wasm_bindgen_test]
async fn exists_tells_a_sealed_database_from_an_empty_one() {
    let name = fresh_name("exists");
    assert!(!WebSecretStore::exists(&name).await.unwrap());
    let store = WebSecretStore::create(&name, PASSPHRASE, cheap())
        .await
        .unwrap();
    drop(store);
    assert!(WebSecretStore::exists(&name).await.unwrap());
    destroy(&name).await;
}

#[wasm_bindgen_test]
async fn destroy_removes_the_store_so_a_new_passphrase_can_create_one() {
    let name = fresh_name("destroy");
    let store = WebSecretStore::create(&name, PASSPHRASE, cheap())
        .await
        .unwrap();
    store
        .set("token", SecretValue::new(b"secret".to_vec()))
        .await
        .unwrap();
    // The browser holds the delete back while a connection is open.
    drop(store);
    WebSecretStore::destroy(&name).await.unwrap();
    assert!(!WebSecretStore::exists(&name).await.unwrap());
    let again = WebSecretStore::create(&name, "another passphrase", cheap())
        .await
        .unwrap();
    assert!(matches!(
        again.get("token").await,
        Err(SecretGetError::NotFound { .. })
    ));
    drop(again);
    destroy(&name).await;
}

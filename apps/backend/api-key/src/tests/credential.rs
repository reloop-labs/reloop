//! The key lifecycle in `credential.rs` against the local Postgres and Redis:
//! what each change stores, when the credential cache is cleared (fail
//! closed), and that bus failures never fail a committed change.

use reloop_service::auth::keys::sha256_hex;
use serde_json::json;

use super::support::{FakeBus, FakeCache, status, with_fixture};
use crate::{credential::KeyChanges, db::ScopeRow};

fn whole_domain(domain_id: &str) -> ScopeRow {
	ScopeRow {
		domain_id: domain_id.into(),
		email: None,
	}
}

#[tokio::test]
async fn create_returns_plaintext_once_and_stores_only_the_hash() {
	with_fixture(|fx| async move {
		let bus = FakeBus::ok();
		let created = fx
			.credential(&FakeCache::ok(), &bus)
			.create(&fx.org, &fx.user, "first", &[])
			.await
			.unwrap();
		let secret = &created.plaintext_key;
		assert!(secret.starts_with("rl_prod_"));
		assert!(created.row.id.starts_with("api_key_"));
		assert_eq!(created.row.key, sha256_hex(secret));
		assert_eq!(created.row.start.as_deref(), Some(&secret[..17]));
		assert_eq!(created.row.prefix.as_deref(), Some("rl_prod"));
		assert_eq!(
			(
				created.row.rate_limit_time_window,
				created.row.rate_limit_max,
				created.row.remaining
			),
			(1000, 100, Some(100))
		);
		assert_eq!(
			bus.published.lock().unwrap().clone(),
			vec![(
				"api_key.created".to_string(),
				json!({"api_key_id": created.row.id, "organizationId": fx.org})
			)]
		);
		assert!(fx.authenticates(secret).await);
	})
	.await;
}

#[tokio::test]
async fn create_succeeds_when_the_bus_fails() {
	with_fixture(|fx| async move {
		let created = fx
			.credential(&FakeCache::ok(), &FakeBus::failing())
			.create(&fx.org, &fx.user, "k", &[])
			.await;
		assert!(created.is_ok());
	})
	.await;
}

#[tokio::test]
async fn create_stores_restrictions_with_the_key_or_nothing() {
	with_fixture(|fx| async move {
		let created = fx
			.credential(&FakeCache::ok(), &FakeBus::ok())
			.create(&fx.org, &fx.user, "k", &[whole_domain(&fx.domain_id)])
			.await
			.unwrap();
		assert_eq!(
			fx.scope_rows(&created.row.id).await,
			[(fx.domain_id.clone(), None)]
		);

		// A restriction that cannot be stored leaves no key behind, rather
		// than a key with full access.
		let bus = FakeBus::ok();
		let error = fx
			.credential(&FakeCache::ok(), &bus)
			.create(&fx.org, &fx.user, "k2", &[whole_domain("dom_missing")])
			.await
			.unwrap_err();
		assert_eq!(error.status.as_u16(), 500);
		assert_eq!(fx.key_count().await, 1);
		assert!(bus.subjects().is_empty());
	})
	.await;
}

#[tokio::test]
async fn disable_revokes_a_cached_secret() {
	with_fixture(|fx| async move {
		let key = fx.create_key("k").await;
		assert!(fx.authenticates(&key.plaintext_key).await);
		let bus = FakeBus::ok();
		let disabled = fx
			.credential(&fx.state.credential_cache, &bus)
			.disable(&key.row.id, &fx.org)
			.await
			.unwrap();
		assert!(!disabled.row.enabled);
		assert_eq!(disabled.creator.unwrap().id, fx.user);
		assert_eq!(bus.subjects(), ["api_key.disabled"]);
		assert!(!fx.authenticates(&key.plaintext_key).await);
	})
	.await;
}

#[tokio::test]
async fn disable_fails_closed_when_the_cache_cannot_be_cleared() {
	with_fixture(|fx| async move {
		let key = fx.create_key("k").await;
		let bus = FakeBus::ok();
		let error = fx
			.credential(&FakeCache::failing(), &bus)
			.disable(&key.row.id, &fx.org)
			.await
			.unwrap_err();
		assert_eq!(error.status.as_u16(), 503);
		assert_eq!(
			error.body.message,
			"Failed to revoke API key credential cache"
		);
		assert_eq!(
			error.body.why.as_deref(),
			Some(
				"The API key was disabled in the database but its auth cache entry could not be cleared."
			)
		);
		// The database change is committed; no event without revocation.
		assert!(!fx.enabled(&key.row.id).await);
		assert!(bus.subjects().is_empty());
	})
	.await;
}

#[tokio::test]
async fn disable_without_a_creator_still_succeeds() {
	with_fixture(|fx| async move {
		let key = fx.create_key("k").await;
		sqlx::query("UPDATE apikey SET user_id = NULL WHERE id = $1")
			.bind(&key.row.id)
			.execute(&fx.state.db)
			.await
			.unwrap();
		let disabled = fx
			.credential(&FakeCache::ok(), &FakeBus::ok())
			.disable(&key.row.id, &fx.org)
			.await
			.unwrap();
		assert!(disabled.creator.is_none());
	})
	.await;
}

#[tokio::test]
async fn disable_succeeds_when_the_bus_fails() {
	with_fixture(|fx| async move {
		let key = fx.create_key("k").await;
		let cache = FakeCache::ok();
		let result = fx
			.credential(&cache, &FakeBus::failing())
			.disable(&key.row.id, &fx.org)
			.await;
		assert!(result.is_ok());
		assert_eq!(cache.revoked(), [(Some(key.row.key), key.row.id)]);
	})
	.await;
}

#[tokio::test]
async fn disable_retry_on_a_disabled_key_still_clears_the_cache() {
	with_fixture(|fx| async move {
		let key = fx.create_key("k").await;
		fx.credential(&FakeCache::failing(), &FakeBus::ok())
			.disable(&key.row.id, &fx.org)
			.await
			.unwrap_err();
		let (cache, bus) = (FakeCache::ok(), FakeBus::ok());
		fx.credential(&cache, &bus)
			.disable(&key.row.id, &fx.org)
			.await
			.unwrap();
		// Already disabled: the cache is still cleared, but no second event.
		assert_eq!(cache.revoked().len(), 1);
		assert!(bus.subjects().is_empty());
	})
	.await;
}

#[tokio::test]
async fn delete_revokes_a_cached_secret_and_soft_deletes() {
	with_fixture(|fx| async move {
		let key = fx.create_key("k").await;
		assert!(fx.authenticates(&key.plaintext_key).await);
		let bus = FakeBus::ok();
		fx.credential(&fx.state.credential_cache, &bus)
			.delete(&key.row.id, &fx.org)
			.await
			.unwrap();
		assert!(!fx.authenticates(&key.plaintext_key).await);
		assert_eq!(bus.subjects(), ["api_key.deleted"]);
		let (enabled, deleted): (bool, bool) =
			sqlx::query_as("SELECT enabled, deleted_at IS NOT NULL FROM apikey WHERE id = $1")
				.bind(&key.row.id)
				.fetch_one(&fx.state.db)
				.await
				.unwrap();
		assert_eq!((enabled, deleted), (false, true));
	})
	.await;
}

#[tokio::test]
async fn delete_fails_closed_and_tolerates_bus_failures() {
	with_fixture(|fx| async move {
		let key = fx.create_key("k").await;
		let error = fx
			.credential(&FakeCache::failing(), &FakeBus::ok())
			.delete(&key.row.id, &fx.org)
			.await
			.unwrap_err();
		assert_eq!(error.status.as_u16(), 503);
		assert_eq!(
			error.body.fix.as_deref(),
			Some("Retry the delete operation. If the problem persists, contact support.")
		);
		// Retrying an already deleted key succeeds, even with NATS down.
		assert!(
			fx.credential(&FakeCache::ok(), &FakeBus::failing())
				.delete(&key.row.id, &fx.org)
				.await
				.is_ok()
		);
	})
	.await;
}

#[tokio::test]
async fn delete_after_the_row_is_gone_clears_the_cache_by_id() {
	with_fixture(|fx| async move {
		let key = fx.create_key("k").await;
		assert!(fx.authenticates(&key.plaintext_key).await);
		sqlx::query("DELETE FROM apikey WHERE id = $1")
			.bind(&key.row.id)
			.execute(&fx.state.db)
			.await
			.unwrap();
		// The cached credential still authenticates until it is cleared.
		assert!(fx.authenticates(&key.plaintext_key).await);
		let bus = FakeBus::ok();
		fx.credential(&fx.state.credential_cache, &bus)
			.delete(&key.row.id, &fx.org)
			.await
			.unwrap();
		assert!(!fx.authenticates(&key.plaintext_key).await);
		assert!(bus.subjects().is_empty());

		let cache = FakeCache::failing();
		let error = fx
			.credential(&cache, &FakeBus::ok())
			.delete("api_key_missing", &fx.org)
			.await
			.unwrap_err();
		assert_eq!(error.status.as_u16(), 503);
		assert_eq!(cache.revoked(), [(None, "api_key_missing".to_string())]);
	})
	.await;
}

#[tokio::test]
async fn rotate_revokes_the_old_secret_and_the_new_one_works() {
	with_fixture(|fx| async move {
		let key = fx.create_key("k").await;
		assert!(fx.authenticates(&key.plaintext_key).await);
		let bus = FakeBus::ok();
		let rotated = fx
			.credential(&fx.state.credential_cache, &bus)
			.rotate(&key.row.id, &fx.org)
			.await
			.unwrap();
		assert_eq!(rotated.row.id, key.row.id);
		assert_ne!(rotated.plaintext_key, key.plaintext_key);
		assert_eq!(rotated.row.key, sha256_hex(&rotated.plaintext_key));
		assert!(!fx.authenticates(&key.plaintext_key).await);
		// Not pre-warmed: authenticates from the database.
		assert!(fx.authenticates(&rotated.plaintext_key).await);
		assert_eq!(bus.subjects(), ["api_key.rotated"]);
	})
	.await;
}

#[tokio::test]
async fn rotate_fails_closed_and_tolerates_bus_failures() {
	with_fixture(|fx| async move {
		let key = fx.create_key("k").await;
		let error = fx
			.credential(&FakeCache::failing(), &FakeBus::ok())
			.rotate(&key.row.id, &fx.org)
			.await
			.unwrap_err();
		assert_eq!(error.status.as_u16(), 503);
		assert!(
			fx.credential(&FakeCache::ok(), &FakeBus::failing())
				.rotate(&key.row.id, &fx.org)
				.await
				.is_ok()
		);
	})
	.await;
}

#[tokio::test]
async fn rotate_of_a_missing_key_is_404_before_cache_or_bus() {
	with_fixture(|fx| async move {
		let (cache, bus) = (FakeCache::ok(), FakeBus::ok());
		let error = fx
			.credential(&cache, &bus)
			.rotate("api_key_missing", &fx.org)
			.await
			.unwrap_err();
		assert_eq!(error.status.as_u16(), 404);
		assert_eq!(
			error.body.why.as_deref(),
			Some("No API key with ID \"api_key_missing\" exists for your organization.")
		);
		assert!(cache.revoked().is_empty());
		assert!(bus.subjects().is_empty());
	})
	.await;
}

#[tokio::test]
async fn rotate_retry_clears_a_stale_secret_through_the_id_index() {
	with_fixture(|fx| async move {
		let key = fx.create_key("k").await;
		assert!(fx.authenticates(&key.plaintext_key).await);
		// The first rotate commits but cannot clear the cache.
		fx.credential(&FakeCache::failing(), &FakeBus::ok())
			.rotate(&key.row.id, &fx.org)
			.await
			.unwrap_err();
		assert!(fx.authenticates(&key.plaintext_key).await);
		// The retry clears the original secret via apikey:v1:id:<id>.
		fx.credential(&fx.state.credential_cache, &FakeBus::ok())
			.rotate(&key.row.id, &fx.org)
			.await
			.unwrap();
		assert!(!fx.authenticates(&key.plaintext_key).await);
	})
	.await;
}

/// An earlier secret that is still cached (here: a rotate committed but
/// could not clear the cache) must not survive a later disable or delete.
#[tokio::test]
async fn disable_and_delete_also_revoke_an_older_cached_secret() {
	with_fixture(|fx| async move {
		for revoke in ["disable", "delete"] {
			let key = fx.create_key(revoke).await;
			assert!(fx.authenticates(&key.plaintext_key).await);
			fx.credential(&FakeCache::failing(), &FakeBus::ok())
				.rotate(&key.row.id, &fx.org)
				.await
				.unwrap_err();
			assert!(fx.authenticates(&key.plaintext_key).await);

			let bus = FakeBus::ok();
			let credential = fx.credential(&fx.state.credential_cache, &bus);
			match revoke {
				"disable" => credential.disable(&key.row.id, &fx.org).await.map(drop),
				_ => credential.delete(&key.row.id, &fx.org).await,
			}
			.unwrap();
			assert!(!fx.authenticates(&key.plaintext_key).await, "{revoke}");
		}
	})
	.await;
}

#[tokio::test]
async fn every_revoke_clears_by_hash_and_by_id() {
	with_fixture(|fx| async move {
		let key = fx.create_key("k").await;
		let (cache, bus) = (FakeCache::ok(), FakeBus::ok());
		let credential = fx.credential(&cache, &bus);
		credential.disable(&key.row.id, &fx.org).await.unwrap();
		credential.enable(&key.row.id, &fx.org).await.unwrap();
		let rotated = credential.rotate(&key.row.id, &fx.org).await.unwrap();
		credential.delete(&key.row.id, &fx.org).await.unwrap();
		let id = key.row.id.clone();
		assert_eq!(
			cache.revoked(),
			[
				(Some(key.row.key.clone()), id.clone()),
				(Some(key.row.key), id.clone()),
				(Some(rotated.row.key), id),
			]
		);
	})
	.await;
}

#[tokio::test]
async fn rotate_returns_the_restrictions_read_before_commit() {
	with_fixture(|fx| async move {
		let scope = [whole_domain(&fx.domain_id)];
		let created = fx
			.credential(&FakeCache::ok(), &FakeBus::ok())
			.create(&fx.org, &fx.user, "k", &scope)
			.await
			.unwrap();
		assert_eq!(created.scope.len(), 1);
		assert_eq!(created.scope[0].domain, fx.domain);
		let rotated = fx
			.credential(&FakeCache::ok(), &FakeBus::ok())
			.rotate(&created.row.id, &fx.org)
			.await
			.unwrap();
		assert_eq!(rotated.scope, created.scope);
		assert!(!format!("{rotated:?}").contains(&rotated.plaintext_key));
	})
	.await;
}

#[tokio::test]
async fn enable_is_idempotent_and_publishes_once() {
	with_fixture(|fx| async move {
		let key = fx.create_key("k").await;
		fx.credential(&FakeCache::ok(), &FakeBus::ok())
			.disable(&key.row.id, &fx.org)
			.await
			.unwrap();
		let (cache, bus) = (FakeCache::ok(), FakeBus::ok());
		let credential = fx.credential(&cache, &bus);
		let enabled = credential.enable(&key.row.id, &fx.org).await.unwrap();
		assert!(enabled.row.enabled);
		credential.enable(&key.row.id, &fx.org).await.unwrap();
		assert_eq!(bus.subjects(), ["api_key.enabled"]);
		assert_eq!(
			status(credential.enable("api_key_missing", &fx.org).await),
			404
		);

		fx.credential(&FakeCache::ok(), &FakeBus::ok())
			.disable(&key.row.id, &fx.org)
			.await
			.unwrap();
		assert!(
			fx.credential(&FakeCache::ok(), &FakeBus::failing())
				.enable(&key.row.id, &fx.org)
				.await
				.is_ok()
		);
	})
	.await;
}

fn rename(name: &str) -> KeyChanges<'_> {
	KeyChanges {
		name: Some(name),
		scope: None,
	}
}

#[tokio::test]
async fn update_renames_and_publishes() {
	with_fixture(|fx| async move {
		let key = fx.create_key("before").await;
		let bus = FakeBus::ok();
		let updated = fx
			.credential(&FakeCache::ok(), &bus)
			.update(&key.row.id, &fx.org, rename("after"))
			.await
			.unwrap();
		assert_eq!(updated.row.name.as_deref(), Some("after"));
		assert_eq!(bus.subjects(), ["api_key.updated"]);

		let (cache, bus) = (FakeCache::ok(), FakeBus::ok());
		let credential = fx.credential(&cache, &bus);
		assert_eq!(
			status(
				credential
					.update("api_key_missing", &fx.org, rename("x"))
					.await
			),
			404
		);
		// Another organization cannot touch the key.
		assert_eq!(
			status(
				credential
					.update(&key.row.id, "org_other", rename("x"))
					.await
			),
			404
		);
		assert!(
			fx.credential(&FakeCache::ok(), &FakeBus::failing())
				.update(&key.row.id, &fx.org, rename("again"))
				.await
				.is_ok()
		);
	})
	.await;
}

#[tokio::test]
async fn update_applies_name_and_scope_together() {
	with_fixture(|fx| async move {
		let key = fx.create_key("before").await;
		let scope = [whole_domain(&fx.domain_id)];
		let changes = KeyChanges {
			name: Some("after"),
			scope: Some(&scope),
		};
		let updated = fx
			.credential(&FakeCache::ok(), &FakeBus::ok())
			.update(&key.row.id, &fx.org, changes)
			.await
			.unwrap();
		assert_eq!(updated.row.name.as_deref(), Some("after"));
		assert_eq!(
			fx.scope_rows(&key.row.id).await,
			[(fx.domain_id.clone(), None)]
		);
	})
	.await;
}

#[tokio::test]
async fn update_is_all_or_nothing() {
	with_fixture(|fx| async move {
		let key = fx.create_key("before").await;
		// The scope insert fails on its domain foreign key after the rename
		// ran in the same transaction; neither change may stick.
		let scope = [whole_domain("dom_missing")];
		let changes = KeyChanges {
			name: Some("after"),
			scope: Some(&scope),
		};
		let bus = FakeBus::ok();
		let error = fx
			.credential(&FakeCache::ok(), &bus)
			.update(&key.row.id, &fx.org, changes)
			.await
			.unwrap_err();
		assert_eq!(error.status.as_u16(), 500);
		assert_eq!(fx.name(&key.row.id).await.as_deref(), Some("before"));
		assert!(fx.scope_rows(&key.row.id).await.is_empty());
		assert!(bus.subjects().is_empty());
	})
	.await;
}

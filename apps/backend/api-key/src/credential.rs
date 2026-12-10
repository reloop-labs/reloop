//! The API key lifecycle: create, update, enable, disable, delete, rotate.
//!
//! Every change runs in a transaction that locks the key's row. Revoking
//! changes (disable, delete, rotate) then clear the auth credential cache
//! *fail closed*, by hash and through the id index: if the cache cannot be
//! cleared the old secret may still authenticate, so the caller gets a 503
//! and can retry. Bus events go out last and best-effort, so auth never
//! depends on NATS.
//!
//! The cache and the bus are traits so tests can make either one fail.

use std::future::Future;

use reloop_service::{
	ApiError, ApiResult,
	auth::{apikey, keys::API_KEY_PREFIX},
	bus::{Bus, events},
	cache::RedisCache,
};
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};

use crate::{
	db::{self, ScopeRow},
	errors::{self, Revoked},
	models::{ApiKeyRow, ApiKeyWithCreator, ScopeView},
};

/// The shared auth credential cache, keyed by the hashed secret.
pub trait CredentialCache: Sync {
	/// Evicts a revoked key: `hashed_key` when known, and any secret its id
	/// index points at. See [`apikey::revoke`], which also evicts again
	/// later in case a concurrent validation re-caches the old secret.
	fn revoke(
		&self,
		hashed_key: Option<&str>,
		api_key_id: &str,
	) -> impl Future<Output = anyhow::Result<()>> + Send;
}

impl CredentialCache for RedisCache {
	async fn revoke(&self, hashed_key: Option<&str>, api_key_id: &str) -> anyhow::Result<()> {
		apikey::revoke(self, hashed_key, api_key_id).await
	}
}

/// Where lifecycle events (`api_key.created`, ...) are published.
pub trait EventBus: Sync {
	fn publish(
		&self,
		subject: &'static str,
		payload: &Value,
	) -> impl Future<Output = anyhow::Result<()>> + Send;
}

impl EventBus for Bus {
	async fn publish(&self, subject: &'static str, payload: &Value) -> anyhow::Result<()> {
		Bus::publish(self, subject, payload).await
	}
}

pub struct Credential<'a, C, B> {
	pub db: &'a PgPool,
	pub cache: &'a C,
	pub bus: &'a B,
}

/// A created or rotated key with its plaintext secret, which is shown to the
/// caller once and never logged or stored. Everything its response needs is
/// read before the change commits, so a committed change always returns
/// the secret.
pub struct KeyWithSecret {
	pub row: ApiKeyRow,
	pub scope: Vec<ScopeView>,
	pub plaintext_key: String,
}

impl std::fmt::Debug for KeyWithSecret {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("KeyWithSecret")
			.field("row", &self.row)
			.field("scope", &self.scope)
			.field("plaintext_key", &"<redacted>")
			.finish()
	}
}

/// What `update` changes; `None` leaves that part as it is.
#[derive(Default)]
pub struct KeyChanges<'a> {
	pub name: Option<&'a str>,
	/// Replaces every restriction; an empty slice gives full access.
	pub scope: Option<&'a [ScopeRow]>,
}

/// A freshly generated secret and the values stored in its place.
struct NewSecret {
	plaintext: String,
	hashed: String,
	/// The displayable beginning, stored in `apikey.start`.
	start: String,
}

impl NewSecret {
	fn generate() -> Self {
		let plaintext = apikey::generate_api_key();
		Self {
			hashed: apikey::hash_api_key(&plaintext),
			start: apikey::key_start(&plaintext),
			plaintext,
		}
	}
}

impl<C: CredentialCache, B: EventBus> Credential<'_, C, B> {
	/// Creates a key with its restrictions in one transaction, so a key never
	/// exists with full access when restrictions were asked for.
	pub async fn create(
		&self,
		organization_id: &str,
		user_id: &str,
		name: &str,
		scope: &[ScopeRow],
	) -> ApiResult<KeyWithSecret> {
		let secret = NewSecret::generate();
		let id = format!("api_key_{}", cuid2::create_id());

		let mut tx = self.db.begin().await.map_err(ApiError::internal)?;
		let new_key = db::NewApiKey {
			id: &id,
			name,
			start: &secret.start,
			prefix: API_KEY_PREFIX,
			hashed_key: &secret.hashed,
			organization_id,
			user_id,
			now: db::now_millis(),
		};
		let Some(row) = db::insert_api_key(&mut *tx, new_key)
			.await
			.map_err(ApiError::internal)?
		else {
			tracing::error!("Failed to create API key");
			return Err(errors::create_failed());
		};
		if !scope.is_empty() {
			db::replace_scope(&mut tx, &id, organization_id, scope)
				.await
				.map_err(ApiError::internal)?;
		}
		let scope = db::load_scope_view(&mut *tx, &id)
			.await
			.map_err(ApiError::internal)?;
		tx.commit().await.map_err(ApiError::internal)?;
		tracing::info!(api_key_id = id, "API key created");

		self.publish(events::API_KEY_CREATED, &id, organization_id)
			.await;
		Ok(KeyWithSecret {
			row,
			scope,
			plaintext_key: secret.plaintext,
		})
	}

	/// Renames the key and/or replaces its restrictions, all or nothing.
	pub async fn update(
		&self,
		id: &str,
		organization_id: &str,
		changes: KeyChanges<'_>,
	) -> ApiResult<ApiKeyWithCreator> {
		let mut tx = self.db.begin().await.map_err(ApiError::internal)?;
		let mut row = lock_live_key(&mut tx, id, organization_id).await?;
		if let Some(name) = changes.name {
			row = db::rename(&mut *tx, id, organization_id, name)
				.await
				.map_err(ApiError::internal)?
				.ok_or_else(|| errors::not_found(id))?;
		}
		if let Some(scope) = changes.scope {
			db::replace_scope(&mut tx, id, organization_id, scope)
				.await
				.map_err(ApiError::internal)?;
		}
		tx.commit().await.map_err(ApiError::internal)?;
		tracing::info!(api_key_id = id, "API key updated");

		// Subscribers only care about renames; restrictions are read live.
		if changes.name.is_some() {
			self.publish(events::API_KEY_UPDATED, id, organization_id)
				.await;
		}
		self.with_creator(id, organization_id, row).await
	}

	/// Idempotent: enabling an enabled key succeeds without an event.
	pub async fn enable(&self, id: &str, organization_id: &str) -> ApiResult<ApiKeyWithCreator> {
		let (row, changed) = self.set_enabled(id, organization_id, true).await?;
		if changed {
			self.publish(events::API_KEY_ENABLED, id, organization_id)
				.await;
		}
		self.with_creator(id, organization_id, row).await
	}

	/// The cache is cleared even when the key was already disabled, so
	/// retrying after a failed invalidation still revokes it.
	pub async fn disable(&self, id: &str, organization_id: &str) -> ApiResult<ApiKeyWithCreator> {
		let (row, changed) = self.set_enabled(id, organization_id, false).await?;
		let cleared = self.cache.revoke(Some(&row.key), id).await;
		require_cleared(id, Revoked::Disabled, cleared)?;
		if changed {
			self.publish(events::API_KEY_DISABLED, id, organization_id)
				.await;
		}
		self.with_creator(id, organization_id, row).await
	}

	/// Soft delete. Idempotent: deleting a missing or already deleted key
	/// still clears its cache entry and succeeds.
	pub async fn delete(&self, id: &str, organization_id: &str) -> ApiResult<()> {
		let mut tx = self.db.begin().await.map_err(ApiError::internal)?;
		let locked = db::lock_api_key(&mut *tx, id, organization_id)
			.await
			.map_err(ApiError::internal)?;
		if let Some(row) = locked.as_ref().filter(|row| row.deleted_at.is_none()) {
			db::soft_delete(&mut *tx, &row.id, organization_id)
				.await
				.map_err(ApiError::internal)?
				.ok_or_else(|| errors::delete_failed(id))?;
		}
		tx.commit().await.map_err(ApiError::internal)?;

		let Some(row) = locked else {
			// The row is gone (a retry after an earlier delete committed), so
			// the hash is unknown: clear any cache entry through the id index.
			tracing::warn!(
				api_key_id = id,
				"API key not found; clearing its cache by id"
			);
			let cleared = self.cache.revoke(None, id).await;
			return require_cleared(id, Revoked::Deleted, cleared);
		};
		let cleared = self.cache.revoke(Some(&row.key), id).await;
		require_cleared(id, Revoked::Deleted, cleared)?;
		tracing::info!(api_key_id = id, "API key deleted");
		self.publish(events::API_KEY_DELETED, id, organization_id)
			.await;
		Ok(())
	}

	/// New secret, same id. The old secret stops working immediately: its
	/// cache entry is cleared by hash, and also through the id index in case
	/// an earlier rotate committed but failed to clear the cache.
	pub async fn rotate(&self, id: &str, organization_id: &str) -> ApiResult<KeyWithSecret> {
		let secret = NewSecret::generate();

		let mut tx = self.db.begin().await.map_err(ApiError::internal)?;
		let old = lock_live_key(&mut tx, id, organization_id).await?;
		let row = db::set_secret(&mut *tx, id, organization_id, &secret.hashed, &secret.start)
			.await
			.map_err(ApiError::internal)?
			.ok_or_else(|| errors::rotate_failed(id))?;
		let scope = db::load_scope_view(&mut *tx, id)
			.await
			.map_err(ApiError::internal)?;
		tx.commit().await.map_err(ApiError::internal)?;
		tracing::info!(api_key_id = id, "API key rotated");

		let cleared = self.cache.revoke(Some(&old.key), id).await;
		require_cleared(id, Revoked::Rotated, cleared)?;
		self.publish(events::API_KEY_ROTATED, id, organization_id)
			.await;
		Ok(KeyWithSecret {
			row,
			scope,
			plaintext_key: secret.plaintext,
		})
	}

	/// Sets `enabled` under a row lock. Returns the committed row and whether
	/// it changed.
	async fn set_enabled(
		&self,
		id: &str,
		organization_id: &str,
		enabled: bool,
	) -> ApiResult<(ApiKeyRow, bool)> {
		let mut tx = self.db.begin().await.map_err(ApiError::internal)?;
		let row = lock_live_key(&mut tx, id, organization_id).await?;
		if row.enabled == enabled {
			tracing::info!(api_key_id = id, enabled, "API key already in this state");
			return Ok((row, false));
		}
		let updated = db::set_enabled(&mut *tx, id, organization_id, enabled)
			.await
			.map_err(ApiError::internal)?
			.ok_or_else(|| {
				if enabled {
					errors::enable_failed(id)
				} else {
					errors::disable_failed(id)
				}
			})?;
		tx.commit().await.map_err(ApiError::internal)?;
		tracing::info!(api_key_id = id, enabled, "API key enabled state changed");
		Ok((updated, true))
	}

	/// Best-effort: the change is committed, so a NATS failure is only logged.
	/// The mixed-case field names are what existing subscribers read.
	async fn publish(&self, subject: &'static str, id: &str, organization_id: &str) {
		let payload = json!({ "api_key_id": id, "organizationId": organization_id });
		if let Err(error) = self.bus.publish(subject, &payload).await {
			tracing::error!(
				api_key_id = id,
				subject,
				error = %format!("{error:#}"),
				"Publishing API key event failed"
			);
		}
	}

	/// The committed row joined with its creator for the response. Never a
	/// 404 after a committed change: if the row vanished in between, it is
	/// returned without a creator.
	async fn with_creator(
		&self,
		id: &str,
		organization_id: &str,
		committed: ApiKeyRow,
	) -> ApiResult<ApiKeyWithCreator> {
		let found = db::find_live_with_creator(self.db, id, organization_id)
			.await
			.map_err(ApiError::internal)?;
		Ok(found.unwrap_or_else(|| {
			tracing::warn!(
				api_key_id = id,
				"API key row missing after a committed change"
			);
			ApiKeyWithCreator {
				row: committed,
				creator: None,
			}
		}))
	}
}

/// Locks a live key; 404 when it is missing or soft-deleted.
async fn lock_live_key(
	tx: &mut PgConnection,
	id: &str,
	organization_id: &str,
) -> ApiResult<ApiKeyRow> {
	db::lock_api_key(tx, id, organization_id)
		.await
		.map_err(ApiError::internal)?
		.filter(|row| row.deleted_at.is_none())
		.ok_or_else(|| {
			tracing::warn!(api_key_id = id, "API key not found");
			errors::not_found(id)
		})
}

/// Fails closed: a 503 when the cache could not be cleared, since the old
/// secret may still authenticate until it is.
fn require_cleared(id: &str, action: Revoked, cleared: anyhow::Result<()>) -> ApiResult<()> {
	cleared.map_err(|error| {
		tracing::error!(
			api_key_id = id,
			error = %format!("{error:#}"),
			"Failed to invalidate API key credential cache"
		);
		errors::credential_cache_revoke(action)
	})
}

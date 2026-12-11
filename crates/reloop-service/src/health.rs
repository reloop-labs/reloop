//! Shared `/health` helpers.

use std::{
	sync::Arc,
	time::{Duration, Instant},
};

use tokio::sync::Mutex;

/// The latest result of a check, reused for `ttl`. `/health` is public, so
/// without this every unauthenticated call would ping the dependencies. The
/// lock is held while a check runs: concurrent callers wait for that one
/// check and share its result instead of starting their own.
pub struct CachedCheck<T> {
	ttl: Duration,
	last: Arc<Mutex<Option<(Instant, T)>>>,
}

impl<T> Clone for CachedCheck<T> {
	fn clone(&self) -> Self {
		Self {
			ttl: self.ttl,
			last: self.last.clone(),
		}
	}
}

impl<T: Clone> CachedCheck<T> {
	pub fn new(ttl: Duration) -> Self {
		Self {
			ttl,
			last: Arc::new(Mutex::new(None)),
		}
	}

	/// The cached result while fresh, else the result of `check`, cached.
	pub async fn get_or_run<F: Future<Output = T>>(&self, check: impl FnOnce() -> F) -> T {
		let mut last = self.last.lock().await;
		if let Some((at, result)) = last.as_ref()
			&& at.elapsed() < self.ttl
		{
			return result.clone();
		}
		let result = check().await;
		*last = Some((Instant::now(), result.clone()));
		result
	}
}

#[cfg(test)]
mod tests {
	use std::sync::atomic::{AtomicUsize, Ordering};

	use super::*;

	#[tokio::test]
	async fn concurrent_calls_share_one_check() {
		let cache = CachedCheck::new(Duration::from_millis(200));
		let runs = Arc::new(AtomicUsize::new(0));
		let check = || {
			let runs = runs.clone();
			async move {
				runs.fetch_add(1, Ordering::SeqCst);
				tokio::time::sleep(Duration::from_millis(50)).await;
				7
			}
		};
		let results =
			futures_util::future::join_all((0..20).map(|_| cache.get_or_run(check))).await;
		assert!(results.iter().all(|&r| r == 7));
		assert_eq!(runs.load(Ordering::SeqCst), 1);
		tokio::time::sleep(Duration::from_millis(250)).await;
		cache.get_or_run(check).await;
		assert_eq!(runs.load(Ordering::SeqCst), 2);
	}
}

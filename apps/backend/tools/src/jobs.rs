//! Background batch jobs with a process-wide cap (`activeBatchJobs` in
//! `email-health-check.controllers.ts`). A job holds its slot until it ends,
//! panics included, so the count can never leak.

use std::{future::Future, sync::Arc};

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

#[derive(Clone)]
pub struct BatchSlots {
	slots: Arc<Semaphore>,
}

impl BatchSlots {
	pub fn new(max_concurrent: usize) -> Self {
		Self {
			slots: Arc::new(Semaphore::new(max_concurrent.max(1))),
		}
	}

	/// Reserves a slot now, or `None` when all are taken (answer 503
	/// `errors::batch_busy`). Reserve **before** charging budgets or writing
	/// the job record, so a burst can't all pass the check.
	pub fn try_reserve(&self) -> Option<BatchSlot> {
		self.slots
			.clone()
			.try_acquire_owned()
			.ok()
			.map(|permit| BatchSlot { permit })
	}

	pub fn available(&self) -> usize {
		self.slots.available_permits()
	}
}

/// A reserved slot. Dropping it without [`BatchSlot::spawn`] frees it.
pub struct BatchSlot {
	permit: OwnedSemaphorePermit,
}

impl BatchSlot {
	/// Runs `job` in the background; the slot is released when it finishes.
	pub fn spawn<F>(self, job: F)
	where
		F: Future<Output = ()> + Send + 'static,
	{
		let permit = self.permit;
		tokio::spawn(async move {
			job.await;
			drop(permit);
		});
	}
}

#[cfg(test)]
mod tests {
	use std::time::Duration;

	use super::*;

	#[tokio::test]
	async fn caps_concurrent_jobs_and_frees_slots() {
		let slots = BatchSlots::new(2);
		let (tx, rx) = tokio::sync::oneshot::channel::<()>();
		slots.try_reserve().unwrap().spawn(async move {
			let _ = rx.await;
		});
		let second = slots.try_reserve().unwrap();
		assert!(slots.try_reserve().is_none());
		drop(second);
		assert_eq!(slots.available(), 1);
		tx.send(()).unwrap();
		tokio::time::sleep(Duration::from_millis(20)).await;
		assert_eq!(slots.available(), 2);
	}

	#[tokio::test]
	async fn a_panicking_job_frees_its_slot() {
		let slots = BatchSlots::new(1);
		slots
			.try_reserve()
			.unwrap()
			.spawn(async { panic!("job failed") });
		tokio::time::sleep(Duration::from_millis(20)).await;
		assert_eq!(slots.available(), 1);
	}
}

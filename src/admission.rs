//! Batas pekerjaan aktif dan antreannya.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::error::ApiError;

pub struct Gate {
    slots: Arc<Semaphore>,
    queue_depth: usize,
    queue_timeout: Duration,
    waiting: AtomicUsize,
}

/// Tempat di antrean; dilepas juga bila future yang menunggu dijatuhkan.
struct Place<'a>(&'a AtomicUsize);

impl Drop for Place<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Gate {
    /// `queue_timeout` nol berarti menunggu tanpa batas.
    pub fn new(max_concurrent: usize, queue_depth: usize, queue_timeout: Duration) -> Self {
        Self {
            slots: Arc::new(Semaphore::new(max_concurrent.max(1))),
            queue_depth,
            queue_timeout,
            waiting: AtomicUsize::new(0),
        }
    }

    fn refusal(&self) -> ApiError {
        ApiError::busy((self.queue_timeout.as_secs_f64().ceil() as u64).max(1))
    }

    /// Slot tetap terpakai selama permit hidup; pindahkan permit ke pekerjaan itu sendiri.
    pub async fn acquire(&self) -> Result<OwnedSemaphorePermit, ApiError> {
        if let Ok(permit) = self.slots.clone().try_acquire_owned() {
            return Ok(permit);
        }
        let ahead = self.waiting.fetch_add(1, Ordering::SeqCst);
        let _place = Place(&self.waiting);
        if ahead >= self.queue_depth {
            return Err(self.refusal());
        }
        let wait = self.slots.clone().acquire_owned();
        let permit = if self.queue_timeout.is_zero() {
            wait.await
        } else {
            tokio::time::timeout(self.queue_timeout, wait)
                .await
                .map_err(|_| self.refusal())?
        };
        permit.map_err(|_| ApiError::internal())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn gate(queue: usize, timeout_ms: u64) -> Arc<Gate> {
        Arc::new(Gate::new(1, queue, Duration::from_millis(timeout_ms)))
    }

    async fn settle() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    #[tokio::test]
    async fn a_waiter_gets_the_slot_and_a_full_queue_is_refused_at_once() {
        let gate = gate(1, 10_000);
        let first = gate.acquire().await.unwrap();
        let waiting = tokio::spawn({
            let gate = gate.clone();
            async move { gate.acquire().await.map(drop) }
        });
        settle().await;
        let refused = gate.acquire().await.unwrap_err();
        assert_eq!((refused.status, refused.code), (503, "busy"));
        assert_eq!(refused.retry_after, Some(10));
        drop(first);
        waiting.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn waiting_too_long_is_refused() {
        let gate = gate(1, 30);
        let _held = gate.acquire().await.unwrap();
        assert_eq!(gate.acquire().await.unwrap_err().code, "busy");
    }

    #[tokio::test]
    async fn a_waiter_that_gives_up_frees_its_place_in_the_queue() {
        let gate = gate(1, 10_000);
        let held = gate.acquire().await.unwrap();
        let gone = tokio::spawn({
            let gate = gate.clone();
            async move { gate.acquire().await.map(drop) }
        });
        settle().await;
        gone.abort();
        let _ = gone.await;
        let next = tokio::spawn({
            let gate = gate.clone();
            async move { gate.acquire().await.map(drop) }
        });
        settle().await;
        drop(held);
        next.await.unwrap().unwrap();
    }
}

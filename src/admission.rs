//! Batas pekerjaan aktif dan antreannya.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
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

    /// Tidak ada slot kosong dan antrean penuh: yang berikutnya ditolak.
    pub fn full(&self) -> bool {
        self.slots.available_permits() == 0
            && self.waiting.load(Ordering::SeqCst) >= self.queue_depth
    }

    /// Jawaban gerbang yang penuh.
    pub fn refusal(&self) -> ApiError {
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

/// Batas byte permintaan yang ditahan sekaligus di memori (`admission.Budget` Go).
pub struct Budget {
    max: u64,
    used: Arc<Mutex<u64>>,
}

/// Cadangan byte; dikembalikan saat dijatuhkan.
pub struct Reserved {
    bytes: u64,
    used: Arc<Mutex<u64>>,
}

impl Drop for Reserved {
    fn drop(&mut self) {
        let mut used = self.used.lock().unwrap_or_else(PoisonError::into_inner);
        *used = used.saturating_sub(self.bytes);
    }
}

impl Budget {
    pub fn new(max: u64) -> Self {
        Self {
            max,
            used: Arc::default(),
        }
    }

    /// Memesan `bytes`, atau `None` bila tidak ada tempat. Permintaan yang lebih besar dari seluruh
    /// anggaran tetap masuk selagi tidak ada yang lain, supaya tidak ditolak selamanya.
    pub fn take(&self, bytes: u64) -> Option<Reserved> {
        let mut used = self.used.lock().unwrap_or_else(PoisonError::into_inner);
        if *used > 0 && used.saturating_add(bytes) > self.max {
            return None;
        }
        *used = used.saturating_add(bytes);
        Some(Reserved {
            bytes,
            used: self.used.clone(),
        })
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

    #[tokio::test]
    async fn full_reports_when_the_next_caller_would_be_refused() {
        let gate = gate(0, 1000);
        assert!(!gate.full());
        let held = gate.acquire().await.unwrap();
        assert!(gate.full());
        assert_eq!(gate.refusal().code, "busy");
        drop(held);
        assert!(!gate.full());
        // Dengan antrean, gerbang baru penuh setelah antreannya terisi.
        let gate = Arc::new(Gate::new(1, 1, Duration::from_secs(10)));
        let held = gate.acquire().await.unwrap();
        assert!(!gate.full());
        let waiting = tokio::spawn({
            let gate = gate.clone();
            async move { gate.acquire().await.map(drop) }
        });
        settle().await;
        assert!(gate.full());
        drop(held);
        waiting.await.unwrap().unwrap();
    }

    #[test]
    fn budget_refuses_what_does_not_fit_but_never_the_only_request() {
        let budget = Budget::new(100);
        let first = budget.take(60).unwrap();
        assert!(budget.take(50).is_none());
        let second = budget.take(40).unwrap();
        drop(first);
        assert!(budget.take(61).is_none());
        assert!(budget.take(60).is_some());
        drop(second);
        // Lebih besar dari seluruh anggaran, tetapi sendirian: boleh masuk.
        let big = budget.take(500).unwrap();
        assert!(budget.take(1).is_none());
        drop(big);
        assert!(budget.take(100).is_some());
    }
}

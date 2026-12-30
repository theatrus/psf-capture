//! Backpressure for the one Guard upload stream. Each piece sees the
//! current cap, including changes made after the HTTP request was opened.
use futures_util::{Stream, stream};
use std::{
    io,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    time::Instant,
};

/// Bound memory per piece, even on an unlimited connection.
const CHUNK: u64 = 128 * 1024;
const KIB: u64 = 1024;

#[derive(Default, Clone)]
pub(super) struct Rate(Arc<AtomicU32>);

impl Rate {
    pub fn set(&self, kib_s: u32) {
        self.0.store(kib_s, Ordering::Relaxed);
    }
    fn per_second(&self) -> u64 {
        u64::from(self.0.load(Ordering::Relaxed)) * KIB
    }
}

/// Only intentional delays extend the network deadline. A server that
/// stops accepting data cannot accumulate extra time.
#[derive(Default, Clone)]
pub(super) struct Pacing(Arc<Mutex<Duration>>);
impl Pacing {
    /// Bound reqwest's outer timer for a transfer lowered all the way
    /// to 1 KiB/s mid-file. The tighter deadline below covers stalls.
    pub fn maximum(bytes: u64, network: Duration) -> Duration {
        network + Duration::from_secs(2 * bytes.div_ceil(KIB))
    }

    pub async fn during<F: Future>(&self, network: Duration, work: F) -> Option<F::Output> {
        let mut work = std::pin::pin!(work);
        let start = Instant::now();
        loop {
            let allowance = network + *self.0.lock().unwrap_or_else(|e| e.into_inner());
            if start.elapsed() >= allowance {
                return None;
            }
            if let Ok(done) = tokio::time::timeout_at(start + allowance, &mut work).await {
                return Some(done);
            }
        }
    }

    pub fn stream<R: AsyncRead + Unpin + Send>(
        &self,
        source: R,
        bytes: u64,
        rate: &Rate,
    ) -> impl Stream<Item = io::Result<Vec<u8>>> + Send + use<R> {
        let rate = rate.clone();
        let pacing = self.clone();
        stream::try_unfold(
            (source, bytes, rate, pacing),
            |(mut source, left, rate, pacing)| async move {
                if left == 0 {
                    return Ok(None);
                }
                let speed = rate.per_second();
                // At most 125 ms at the selected rate until the next check.
                let block = if speed == 0 {
                    CHUNK
                } else {
                    CHUNK.min(speed / 8)
                };
                let len = left.min(block);
                let mut chunk = vec![0; len as usize];
                source.read_exact(&mut chunk).await?;
                if speed > 0 {
                    let from = Instant::now();
                    let delay = Duration::from_nanos((len * 1_000_000_000).div_ceil(speed));
                    tokio::time::sleep(delay).await;
                    *pacing.0.lock().unwrap_or_else(|e| e.into_inner()) += from.elapsed();
                }
                Ok(Some((chunk, (source, left - len, rate, pacing))))
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::TryStreamExt;

    #[tokio::test]
    async fn unlimited_is_bounded_and_a_short_input_fails() {
        let data = vec![42; 2 * CHUNK as usize + 43];
        let pace = Pacing::default();
        let chunks: Vec<_> = pace
            .stream(data.as_slice(), data.len() as u64, &Rate::default())
            .try_collect()
            .await
            .unwrap();
        assert_eq!(
            chunks.iter().map(Vec::len).collect::<Vec<_>>(),
            [CHUNK as usize, CHUNK as usize, 43]
        );
        assert_eq!(chunks.concat(), data);
        assert!(pace.0.lock().unwrap().is_zero());
        let short = pace
            .stream(&b"short"[..], 6, &Rate::default())
            .try_collect::<Vec<_>>()
            .await
            .unwrap_err();
        assert_eq!(short.kind(), io::ErrorKind::UnexpectedEof);
    }

    #[tokio::test]
    async fn a_transfer_uses_the_new_rate_without_reopening_the_file() {
        let limit = Rate::default();
        let pace = Pacing::default();
        limit.set(1);
        let data = (0..=255).cycle().take(500).collect::<Vec<u8>>();
        let bytes = pace.stream(data.as_slice(), 500, &limit);
        let mut bytes = std::pin::pin!(bytes);
        let start = Instant::now();
        let first = bytes.try_next().await.unwrap().unwrap();
        assert!(start.elapsed() >= Duration::from_millis(125));
        assert_eq!(first, data[..128]);
        limit.set(2);
        assert_eq!(bytes.try_next().await.unwrap().unwrap(), data[128..384]);
        limit.set(0);
        let paid = *pace.0.lock().unwrap();
        assert!(paid >= Duration::from_millis(250));
        assert_eq!(bytes.try_next().await.unwrap().unwrap(), data[384..]);
        assert!(bytes.try_next().await.unwrap().is_none());
        assert_eq!(*pace.0.lock().unwrap(), paid);
    }

    #[tokio::test]
    async fn only_the_deliberate_wait_extends_delivery() {
        let pace = Pacing::default();
        let work = async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            *pace.0.lock().unwrap() = Duration::from_secs(1);
            tokio::time::sleep(Duration::from_millis(175)).await;
            3
        };
        assert_eq!(pace.during(Duration::from_millis(200), work).await, Some(3));
        let pace = Pacing::default();
        assert_eq!(
            pace.during(Duration::from_millis(50), std::future::pending::<()>())
                .await,
            None
        );
    }
}

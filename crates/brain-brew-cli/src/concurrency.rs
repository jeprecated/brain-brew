//! Order-preserving concurrency for independent work items.

use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};
use std::thread;

use crate::path_authorization::ResolutionLog;

/// Apply `work` to every item on scoped threads and return results in input order.
///
/// Workers share one queue, so uneven items balance across threads. Callers
/// inspect results in input order, so the first error they report is the one a
/// sequential loop would reach. A worker panic resumes on the calling thread.
/// Path lookups made by workers are logged as if the calling thread made them.
pub(crate) fn map_in_order<T, R>(items: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R>
where
    T: Sync,
    R: Send,
{
    let workers = thread::available_parallelism()
        .map_or(1, NonZeroUsize::get)
        .min(items.len());
    if workers <= 1 {
        return items.iter().map(work).collect();
    }
    let next = AtomicUsize::new(0);
    let log = ResolutionLog::current();
    let mut results = (0..items.len()).map(|_| None).collect::<Vec<_>>();
    thread::scope(|scope| {
        let handles = (0..workers)
            .map(|_| {
                scope.spawn(|| {
                    ResolutionLog::install(log.clone(), || {
                        let mut done = Vec::new();
                        loop {
                            let index = next.fetch_add(1, Ordering::Relaxed);
                            let Some(item) = items.get(index) else {
                                return done;
                            };
                            done.push((index, work(item)));
                        }
                    })
                })
            })
            .collect::<Vec<_>>();
        for handle in handles {
            let done = handle
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
            for (index, result) in done {
                results[index] = Some(result);
            }
        }
    });
    results
        .into_iter()
        .map(|result| result.expect("every queued item is processed"))
        .collect()
}

/// Run IO-bound `work` for every item on at most `workers` threads and return
/// the error a sequential loop would reach first.
///
/// `items` is advanced by one worker at a time, in order, so side effects of
/// producing an item stay sequential and at most `workers` items are alive.
/// After any failure no further item is produced, but every item already
/// produced is finished: all items before the reported one have succeeded.
/// The calling thread is one of the workers, so a system that refuses extra
/// threads still completes the work.
pub(crate) fn try_for_each_in_order<T, E: Send>(
    workers: usize,
    items: impl Iterator<Item = Result<T, E>> + Send,
    work: impl Fn(T) -> Result<(), E> + Sync,
) -> Result<(), E> {
    struct Queue<I, E> {
        items: std::iter::Enumerate<I>,
        first_failure: Option<(usize, E)>,
    }
    let queue = Mutex::new(Queue {
        items: items.enumerate(),
        first_failure: None,
    });
    let run_worker = || {
        loop {
            let (index, item) = {
                let mut queue = queue.lock().expect("no worker panicked");
                if queue.first_failure.is_some() {
                    return;
                }
                let Some(next) = queue.items.next() else {
                    return;
                };
                next
            };
            if let Err(error) = item.and_then(&work) {
                let mut queue = queue.lock().expect("no worker panicked");
                if queue
                    .first_failure
                    .as_ref()
                    .is_none_or(|(first, _)| index < *first)
                {
                    queue.first_failure = Some((index, error));
                }
            }
        }
    };
    thread::scope(|scope| {
        for _ in 1..workers {
            if thread::Builder::new()
                .spawn_scoped(scope, run_worker)
                .is_err()
            {
                break;
            }
        }
        run_worker();
    });
    queue
        .into_inner()
        .unwrap_or_else(PoisonError::into_inner)
        .first_failure
        .map_or(Ok(()), |(_, error)| Err(error))
}

#[cfg(test)]
mod tests {
    use std::sync::Barrier;

    use super::*;

    #[test]
    fn results_keep_input_order() {
        let items = (0..257).collect::<Vec<u64>>();
        let results = map_in_order(&items, |item| item * item);
        assert_eq!(
            results,
            items.iter().map(|item| item * item).collect::<Vec<_>>()
        );
    }

    #[test]
    fn empty_input_maps_to_empty_output() {
        assert!(map_in_order(&[] as &[u8], |item| *item).is_empty());
    }
    #[test]
    fn fallible_work_runs_concurrently_and_produces_items_in_order() {
        let mut produced = Vec::new();
        let barrier = Barrier::new(4);
        let done = AtomicUsize::new(0);
        let items = (0..40).map(|item| {
            produced.push(item);
            Ok::<_, usize>(item)
        });
        let result = try_for_each_in_order(4, items, |_| {
            // Passes only while four items are being worked on at once.
            barrier.wait();
            done.fetch_add(1, Ordering::Relaxed);
            Ok(())
        });
        assert_eq!(result, Ok(()));
        assert_eq!(done.into_inner(), 40);
        assert_eq!(produced, (0..40).collect::<Vec<_>>());
    }

    #[test]
    fn the_earliest_failure_wins_even_when_a_later_item_fails_first() {
        let barrier = Barrier::new(2);
        let result = try_for_each_in_order(2, (0..10).map(Ok), |item| {
            if item == 1 {
                barrier.wait();
                return Err(item);
            }
            if item == 0 {
                barrier.wait();
                thread::sleep(std::time::Duration::from_millis(20));
                return Err(item);
            }
            Ok(())
        });
        assert_eq!(result, Err(0));
    }

    #[test]
    fn a_producer_failure_stops_production_and_yields_to_earlier_work_failures() {
        let items = || {
            (0..10).map(|item| {
                assert!(item <= 3, "nothing is produced after a failure");
                if item == 3 { Err("producer") } else { Ok(item) }
            })
        };
        for workers in [0, 1, 2, 8] {
            assert_eq!(
                try_for_each_in_order(workers, items(), |_| Ok(())),
                Err("producer")
            );
            assert_eq!(
                try_for_each_in_order(workers, items(), |item| {
                    if item == 2 { Err("work") } else { Ok(()) }
                }),
                Err("work")
            );
        }
    }
}

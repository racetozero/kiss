//! A few threads that work on one batch after the other.
//!
//! A search has hundreds of batches. New threads for each would cost time, and the allocator keeps
//! some memory for every thread that it has seen.

use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;

type Work<T, R> = Box<dyn FnMut(&T) -> R + Send>;
/// The answers of one thread, each with the number of its item, or what a panic left.
type Answers<R> = std::thread::Result<Vec<(usize, R)>>;

struct Batch<T> {
    items: Vec<T>,
    next: AtomicUsize,
}

struct Helper<T, R> {
    batches: mpsc::Sender<Arc<Batch<T>>>,
    answers: mpsc::Receiver<Answers<R>>,
    thread: JoinHandle<()>,
}

/// The caller's thread and up to `threads - 1` others, which start when a batch needs them and end
/// with the team.
pub struct Team<T, R> {
    threads: usize,
    /// Makes the work of one more thread.
    start: Box<dyn Fn() -> Work<T, R> + Send>,
    own: Work<T, R>,
    helpers: Vec<Helper<T, R>>,
}

impl<T: Send + Sync + 'static, R: Send + 'static> Team<T, R> {
    /// `start` makes the work of each thread, which can keep a buffer for the next item.
    pub fn new<W>(threads: usize, start: impl Fn() -> W + Send + 'static) -> Self
    where
        W: FnMut(&T) -> R + Send + 'static,
    {
        Self {
            threads,
            own: Box::new(start()),
            start: Box::new(move || Box::new(start())),
            helpers: Vec::new(),
        }
    }

    /// Works on all items. Gives them back with the answers, in the same order.
    pub fn run(&mut self, items: Vec<T>) -> (Vec<T>, Vec<R>) {
        let helpers = self.threads.min(items.len()).saturating_sub(1);
        while self.helpers.len() < helpers {
            self.helpers.push(Helper::start((self.start)()));
        }
        let count = items.len();
        let batch = Arc::new(Batch {
            items,
            next: AtomicUsize::new(0),
        });
        for helper in &self.helpers[..helpers] {
            // A helper that panicked has ended, and the others do its part.
            let _ = helper.batches.send(batch.clone());
        }
        let mut all = Vec::with_capacity(count);
        all.extend(batch.work(&mut self.own));
        for helper in &self.helpers[..helpers] {
            match helper.answers.recv() {
                Ok(Ok(answers)) => all.extend(answers),
                Ok(Err(panic)) => resume_unwind(panic),
                Err(_) => {}
            }
        }
        all.sort_unstable_by_key(|(at, _)| *at);
        // Each helper drops its reference before it answers.
        let batch = Arc::into_inner(batch).expect("no helper holds the batch after its answer");
        let answers = all.into_iter().map(|(_, answer)| answer).collect();
        (batch.items, answers)
    }
}

impl<T> Batch<T> {
    fn work<R>(&self, work: &mut Work<T, R>) -> Vec<(usize, R)> {
        std::iter::from_fn(|| {
            let at = self.next.fetch_add(1, Ordering::Relaxed);
            Some((at, work(self.items.get(at)?)))
        })
        .collect()
    }
}

impl<T: Send + Sync + 'static, R: Send + 'static> Helper<T, R> {
    fn start(mut work: Work<T, R>) -> Self {
        let (batches, next) = mpsc::channel::<Arc<Batch<T>>>();
        let (done, answers) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            for batch in next {
                let answer = catch_unwind(AssertUnwindSafe(|| batch.work(&mut work)));
                drop(batch);
                let is_broken = answer.is_err();
                if done.send(answer).is_err() || is_broken {
                    return;
                }
            }
        });
        Self {
            batches,
            answers,
            thread,
        }
    }
}

impl<T, R> Drop for Team<T, R> {
    fn drop(&mut self) {
        for helper in self.helpers.drain(..) {
            drop(helper.batches);
            let _ = helper.thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_keep_the_order_of_the_items() {
        for threads in [0, 1, 3, 8] {
            let mut team = Team::new(threads, || |item: &usize| item * 2);
            for count in [0, 1, 2, 1000] {
                let (items, doubled) = team.run((0..count).collect());
                assert_eq!(items.len(), count);
                assert!(
                    doubled
                        .iter()
                        .eq(items.iter().map(|item| item * 2).collect::<Vec<_>>().iter())
                );
            }
        }
    }

    #[test]
    fn a_panic_reaches_the_caller() {
        let mut team = Team::new(4, || |item: &usize| assert_ne!(*item, 70));
        let failed = catch_unwind(AssertUnwindSafe(|| team.run((0..100).collect())));
        assert!(failed.is_err());
        drop(team);
    }
}

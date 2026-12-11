//! Running independent transfers at once. A limit of one keeps them in order,
//! which the simulated Drive relies on to replay a seed.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use crate::error::Result;

/// Runs `work` on every item, at most `limit` at a time, and returns the results
/// in the items' order. Nothing new starts after a failure.
pub fn each<T: Sync, R: Send>(
    limit: usize,
    items: &[T],
    work: impl Fn(&T) -> Result<R> + Sync,
) -> Result<Vec<R>> {
    if limit <= 1 || items.len() <= 1 {
        return items.iter().map(work).collect();
    }
    let next = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);
    let done: Vec<Mutex<Option<Result<R>>>> = items.iter().map(|_| Mutex::new(None)).collect();
    std::thread::scope(|scope| {
        for _ in 0..limit.min(items.len()) {
            scope.spawn(|| {
                while !failed.load(Ordering::Relaxed) {
                    let at = next.fetch_add(1, Ordering::Relaxed);
                    let Some(item) = items.get(at) else {
                        break;
                    };
                    let result = work(item);
                    failed.fetch_or(result.is_err(), Ordering::Relaxed);
                    *done[at].lock().unwrap_or_else(|e| e.into_inner()) = Some(result);
                }
            });
        }
    });
    done.into_iter()
        .filter_map(|slot| slot.into_inner().unwrap_or_else(|e| e.into_inner()))
        .collect()
}

/// Runs two pieces of work at once if `limit` allows, else `first` then
/// `second`.
pub fn join<A: Send, B: Send>(
    limit: usize,
    first: impl FnOnce() -> Result<A> + Send,
    second: impl FnOnce() -> Result<B> + Send,
) -> Result<(A, B)> {
    if limit <= 1 {
        let first = first()?;
        return Ok((first, second()?));
    }
    std::thread::scope(|scope| {
        let other = scope.spawn(first);
        let second = second();
        let first = match other.join() {
            Ok(result) => result,
            Err(panic) => std::panic::resume_unwind(panic),
        };
        Ok((first?, second?))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Error;

    #[test]
    fn results_keep_their_order_and_failures_surface() {
        let items: Vec<u32> = (0..50).collect();
        let doubled = each(4, &items, |n| Ok(n * 2)).unwrap();
        assert_eq!(doubled, items.iter().map(|n| n * 2).collect::<Vec<_>>());
        let failed = each(4, &items, |&n| match n {
            17 => Err(Error::Io("no".into())),
            _ => Ok(n),
        });
        assert!(failed.is_err());
        assert_eq!(join(4, || Ok(1), || Ok('a')).unwrap(), (1, 'a'));
        assert!(join(4, || Ok(1), || Err::<u8, _>(Error::Io("no".into()))).is_err());
    }
}

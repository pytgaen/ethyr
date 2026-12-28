//! Copying several files at once.
//!
//! A small file is a handful of requests, and nearly all of its time goes into waiting for their
//! answers. While it waits, others can be copied on the same connection.

use std::future::poll_fn;
use std::pin::Pin;
use std::task::Poll;

use tokio::sync::mpsc;

use super::session::SharedWindow;

pub const FILES_AT_ONCE: usize = 8;
/// From this size on, a file keeps the connection busy by itself and is copied alone.
const BIG_FILE: u64 = 256 * 1024;

/// Copy the files that `find` sends, with their size, until it is over. The first error stops
/// everything, but not before the files already begun are done: none is left half copied.
pub async fn copy_files<F, T, C>(
    find: impl Future<Output = anyhow::Result<T>>,
    mut found: mpsc::Receiver<(F, u64)>,
    window: &SharedWindow,
    copy: impl Fn(F) -> C,
) -> anyhow::Result<T>
where
    C: Future<Output = anyhow::Result<()>>,
{
    let copying = async move {
        let mut running = SideBySide::default();
        let mut next: Option<(F, u64)> = None;
        let mut big = false;
        let mut open = true;
        let mut result = Ok(());
        loop {
            // On a slow link, requests of several files would queue up behind each other.
            let at_once = if big {
                1
            } else {
                window.files_at_once(FILES_AT_ONCE)
            };
            if let Some((file, size)) = next.take_if(|(_, size)| {
                running.len() == 0 || (*size < BIG_FILE && running.len() < at_once)
            }) {
                big = size >= BIG_FILE;
                running.add(copy(file));
                continue;
            }
            tokio::select! {
                file = found.recv(), if open && next.is_none() => {
                    open = file.is_some();
                    next = file;
                }
                done = running.next(), if running.len() > 0 => {
                    if done.is_err() && result.is_ok() {
                        result = done;
                        found.close();
                        open = false;
                        next = None;
                    }
                }
                else => return result,
            }
        }
    };
    let (found, copied) = tokio::join!(find, copying);
    // Once copying has failed, `find` only knows that nobody listens any more.
    copied.and(found)
}

/// Run all of `tasks`, several at once, starting them in order.
pub async fn run_all<C: Future<Output = ()>>(tasks: impl IntoIterator<Item = C>) {
    let mut running = SideBySide::default();
    for task in tasks {
        if running.len() == FILES_AT_ONCE {
            running.next().await;
        }
        running.add(task);
    }
    while running.len() > 0 {
        running.next().await;
    }
}

struct SideBySide<C>(Vec<Pin<Box<C>>>);

impl<C> Default for SideBySide<C> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<C: Future> SideBySide<C> {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn add(&mut self, task: C) {
        self.0.push(Box::pin(task));
    }

    /// Let all of them go on until one is over. Never returns when there is none.
    async fn next(&mut self) -> C::Output {
        poll_fn(|cx| {
            for i in 0..self.0.len() {
                if let Poll::Ready(done) = self.0[i].as_mut().poll(cx) {
                    drop(self.0.swap_remove(i));
                    return Poll::Ready(done);
                }
            }
            Poll::Pending
        })
        .await
    }
}

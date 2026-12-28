//! SFTP session that keeps several reads and writes in flight.
//!
//! The high-level session of russh-sftp waits for the answer to each read before it asks for the
//! next block, so a file arrives at one block per round trip, however fast the link is. This one
//! is built on the same crate's raw session, which has no such limit.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Waker};
use std::time::Duration;

use russh_sftp::client::error::Error as SftpError;
use russh_sftp::client::rawsession::Limits;
use russh_sftp::client::{Config, RawSftpSession};
use russh_sftp::extensions;
use russh_sftp::protocol::{FileAttributes, OpenFlags, SftpHandle, StatusCode};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::task::JoinHandle;
use tokio::time::{Instant, timeout};

type SftpResult<T> = Result<T, SftpError>;

/// Size of a read or a write. It is the one of OpenSSH's `sftp`: every server accepts it, and one
/// block does not occupy a slow link for long.
const BLOCK: usize = 32 * 1024;
/// Most blocks in flight for one transfer: 2 MiB, also as in `sftp`.
const MAX_IN_FLIGHT: usize = 64;
const FIRST_IN_FLIGHT: usize = 4;
/// For requests that are answered at once.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// For file contents. `ssh` notices a dead network before that (`ServerAliveInterval`).
const DATA_TIMEOUT: Duration = Duration::from_secs(60);

/// Wait for the answer to a small request.
async fn answered<T>(request: impl Future<Output = SftpResult<T>>) -> SftpResult<T> {
    timeout(REQUEST_TIMEOUT, request)
        .await
        .unwrap_or(Err(SftpError::Timeout))
}

pub struct SftpSession {
    raw: Arc<RawSftpSession>,
    block: usize,
    can_fsync: bool,
}

impl SftpSession {
    pub async fn new<S>(stream: S) -> SftpResult<Self>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let config = Config {
            request_timeout_secs: DATA_TIMEOUT.as_secs(),
            ..Config::default()
        };
        let mut raw = RawSftpSession::new_with_config(stream, config);
        let version = answered(raw.init()).await?;
        let supports = |name| version.extensions.get(name).is_some_and(|v| v == "1");

        let mut block = BLOCK;
        if supports(extensions::LIMITS) {
            let limits = Limits::from(answered(raw.limits()).await?);
            // A packet carries a little more than the block itself.
            let packet_len = limits.packet_len.map(|len| len.saturating_sub(1024));
            for max in [limits.read_len, limits.write_len, packet_len]
                .into_iter()
                .flatten()
            {
                block = block.min(usize::try_from(max).unwrap_or(usize::MAX)).max(1);
            }
            raw.set_limits(limits);
        }
        Ok(Self {
            raw: Arc::new(raw),
            block,
            can_fsync: supports(extensions::FSYNC),
        })
    }

    pub async fn open(&self, path: &str) -> SftpResult<RemoteFile> {
        self.open_with(path, OpenFlags::READ, FileAttributes::empty())
            .await
    }

    pub async fn open_with(
        &self,
        path: &str,
        flags: OpenFlags,
        attrs: FileAttributes,
    ) -> SftpResult<RemoteFile> {
        let sent = Instant::now();
        let handle = answered(self.raw.open(path, flags, attrs)).await?.handle;
        let opened_in = sent.elapsed();
        let window = SharedWindow::default();
        window.lock().link_answers_in(opened_in);
        Ok(RemoteFile {
            raw: Arc::clone(&self.raw),
            handle,
            block: self.block,
            can_fsync: self.can_fsync,
            closed: false,
            opened_in,
            written: 0,
            writes: InFlight::within(&window),
            window,
        })
    }

    pub async fn canonicalize(&self, path: &str) -> SftpResult<String> {
        let name = answered(self.raw.realpath(path)).await?;
        match name.files.into_iter().next() {
            Some(file) => Ok(file.filename),
            None => Err(SftpError::UnexpectedBehavior("no file".to_owned())),
        }
    }

    /// Names and attributes of what `path` contains, without `.` and `..`.
    pub async fn read_dir(&self, path: &str) -> SftpResult<Vec<(String, FileAttributes)>> {
        let handle = answered(self.raw.opendir(path)).await?.handle;
        let mut entries = Vec::new();
        let listed = loop {
            match answered(self.raw.readdir(&handle)).await {
                Ok(name) => entries.extend(name.files.into_iter().map(|f| (f.filename, f.attrs))),
                Err(SftpError::Status(s)) if s.status_code == StatusCode::Eof => break Ok(()),
                Err(err) => break Err(err),
            }
        };
        close_later(&self.raw, handle);
        listed?;
        entries.retain(|(name, _)| name != "." && name != "..");
        Ok(entries)
    }

    /// Attributes of `path`, or of what it points to when it is a link.
    pub async fn metadata(&self, path: &str) -> SftpResult<FileAttributes> {
        Ok(answered(self.raw.stat(path)).await?.attrs)
    }

    pub async fn symlink_metadata(&self, path: &str) -> SftpResult<FileAttributes> {
        Ok(answered(self.raw.lstat(path)).await?.attrs)
    }

    pub async fn set_metadata(&self, path: &str, attrs: FileAttributes) -> SftpResult<()> {
        answered(self.raw.setstat(path, attrs)).await.map(drop)
    }

    pub async fn create_dir(&self, path: &str) -> SftpResult<()> {
        answered(self.raw.mkdir(path, FileAttributes::empty()))
            .await
            .map(drop)
    }

    pub async fn remove_dir(&self, path: &str) -> SftpResult<()> {
        answered(self.raw.rmdir(path)).await.map(drop)
    }

    pub async fn remove_file(&self, path: &str) -> SftpResult<()> {
        answered(self.raw.remove(path)).await.map(drop)
    }

    pub async fn rename(&self, from: &str, to: &str) -> SftpResult<()> {
        answered(self.raw.rename(from, to)).await.map(drop)
    }
}

/// How many blocks to keep in flight. It grows as long as answers come back quickly. On a slow
/// link they queue up instead, and everything else sent on the connection waits behind them.
struct Window {
    size: usize,
    in_flight: usize,
    fastest: Duration,
    /// Answers to come that were already queued when `size` was last reduced.
    settling: usize,
}

impl Window {
    const QUEUE_SOME: Duration = Duration::from_millis(150);
    const QUEUE_LONG: Duration = Duration::from_millis(400);

    fn new() -> Self {
        Self {
            size: FIRST_IN_FLIGHT,
            in_flight: 0,
            fastest: Duration::MAX,
            settling: 0,
        }
    }

    /// How long a request without data took. The first files of a transfer are opened before any
    /// block is on its way: with several of them, the link may never be seen idle again.
    fn link_answers_in(&mut self, took: Duration) {
        self.fastest = self.fastest.min(took);
    }

    /// One of the requests in flight was answered.
    fn answered_in(&mut self, took: Duration) {
        // Quick answers to a few requests say nothing about what a full window would do.
        let was_full = self.in_flight >= self.size;
        self.in_flight = self.in_flight.saturating_sub(1);
        self.fastest = self.fastest.min(took);
        let queued = took - self.fastest;
        let settled = self.settling == 0;
        self.settling = self.settling.saturating_sub(1);
        if queued < Self::QUEUE_SOME && was_full {
            self.size = (self.size + 1).min(MAX_IN_FLIGHT);
        } else if queued > Self::QUEUE_LONG && settled {
            // Once per round: a single hiccup delays every answer in flight.
            self.settling = self.size;
            self.size = (self.size / 2).max(1);
        }
    }
}

/// The window of files copied at the same time: together they must not queue up more than one
/// would.
#[derive(Clone)]
pub struct SharedWindow(Arc<Mutex<Window>>);

impl Default for SharedWindow {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(Window::new())))
    }
}

impl SharedWindow {
    fn lock(&self) -> MutexGuard<'_, Window> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// How many files to copy at once, `most` unless they would queue up on a slow link.
    pub fn files_at_once(&self, most: usize) -> usize {
        let size = self.lock().size;
        if size > FIRST_IN_FLIGHT {
            most
        } else {
            size.min(most)
        }
    }
}

/// Requests sent and not answered yet, oldest first.
struct InFlight<T> {
    requests: VecDeque<JoinHandle<(SftpResult<T>, Duration)>>,
    window: SharedWindow,
}

impl<T> InFlight<T> {
    fn within(window: &SharedWindow) -> Self {
        Self {
            requests: VecDeque::new(),
            window: window.clone(),
        }
    }

    /// Forget the requests that are not answered yet.
    fn abandon(&mut self) {
        self.window.lock().in_flight -= self.requests.len();
        for request in self.requests.drain(..) {
            request.abort();
        }
    }
}

impl<T: Send + 'static> InFlight<T> {
    /// Whether to wait for an answer first. One request is always allowed: every file goes on.
    fn is_full(&self) -> bool {
        let window = self.window.lock();
        !self.requests.is_empty() && window.in_flight >= window.size
    }

    fn send(&mut self, request: impl Future<Output = SftpResult<T>> + Send + 'static) {
        self.window.lock().in_flight += 1;
        self.requests.push_back(tokio::spawn(async move {
            let sent = Instant::now();
            (request.await, sent.elapsed())
        }));
    }

    /// The answer to the oldest request, `None` when there is nothing to wait for.
    async fn next(&mut self) -> Option<SftpResult<T>> {
        let answer = self.requests.front_mut()?.await;
        self.requests.pop_front();
        let (result, took) = answer.unwrap_or_else(|err| {
            let err = SftpError::UnexpectedBehavior(err.to_string());
            (Err(err), Duration::ZERO)
        });
        self.window.lock().answered_in(took);
        Some(result)
    }
}

impl<T> Drop for InFlight<T> {
    fn drop(&mut self) {
        self.abandon();
    }
}

/// An open remote file.
pub struct RemoteFile {
    raw: Arc<RawSftpSession>,
    handle: SftpHandle,
    block: usize,
    can_fsync: bool,
    closed: bool,
    opened_in: Duration,
    window: SharedWindow,
    /// Where the next write goes.
    written: u64,
    writes: InFlight<()>,
}

impl RemoteFile {
    /// Share the window of the other files of a transfer, all on the same connection. To call
    /// before the first read or write.
    pub fn sharing(mut self, window: &SharedWindow) -> Self {
        window.lock().link_answers_in(self.opened_in);
        self.window = window.clone();
        self.writes = InFlight::within(window);
        self
    }

    pub async fn metadata(&self) -> SftpResult<FileAttributes> {
        Ok(answered(self.raw.fstat(&self.handle)).await?.attrs)
    }

    pub async fn set_metadata(&self, attrs: FileAttributes) -> SftpResult<()> {
        answered(self.raw.fsetstat(&self.handle, attrs))
            .await
            .map(drop)
    }

    /// Read the whole file in order. `size` is what it is believed to contain: the end is still
    /// where the server says it is.
    pub fn blocks(&self, size: u64) -> Blocks<'_> {
        self.blocks_between(0, size, u64::MAX)
    }

    fn blocks_between(&self, start: u64, expected_end: u64, limit: u64) -> Blocks<'_> {
        Blocks {
            file: self,
            next: start,
            expected_end,
            limit,
            reads: InFlight::within(&self.window),
        }
    }

    /// Read at most `max` bytes from `start`. The result is shorter only when the file is.
    pub async fn read_at(&self, start: u64, max: usize) -> SftpResult<Vec<u8>> {
        let limit = start.saturating_add(max as u64);
        let mut blocks = self.blocks_between(start, limit, limit);
        let mut out = Vec::new();
        while let Some(block) = blocks.next().await? {
            out.extend_from_slice(&block);
        }
        Ok(out)
    }

    pub async fn read_to_end(&self) -> SftpResult<Vec<u8>> {
        let mut blocks = self.blocks(self.metadata().await?.size.unwrap_or(0));
        let mut out = Vec::new();
        while let Some(block) = blocks.next().await? {
            out.extend_from_slice(&block);
        }
        Ok(out)
    }

    /// Add `data` at the end of what was written. An error may come from an earlier call:
    /// only [`Self::close`] tells that everything has arrived.
    pub async fn write_all(&mut self, data: &[u8]) -> SftpResult<()> {
        for block in data.chunks(self.block) {
            while self.writes.is_full() {
                self.writes.next().await.transpose()?;
            }
            let (raw, handle) = (Arc::clone(&self.raw), self.handle.clone());
            let (offset, block) = (self.written, block.to_vec());
            self.written += block.len() as u64;
            self.writes
                .send(async move { raw.write(handle, offset, block).await.map(drop) });
        }
        Ok(())
    }

    async fn finish_writes(&mut self) -> SftpResult<()> {
        while let Some(result) = self.writes.next().await {
            result?;
        }
        Ok(())
    }

    /// Wait for every write, then for the server's disk if it can tell.
    pub async fn sync_all(&mut self) -> SftpResult<()> {
        self.finish_writes().await?;
        if self.can_fsync {
            // Slow disks take their time: this one gets the longer timeout.
            self.raw.fsync(&self.handle).await?;
        }
        Ok(())
    }

    /// Wait for every write and close the file.
    pub async fn close(mut self) -> SftpResult<()> {
        self.finish_writes().await?;
        self.closed = true;
        answered(self.raw.close(&self.handle)).await.map(drop)
    }
}

impl Drop for RemoteFile {
    fn drop(&mut self) {
        if !self.closed {
            close_later(&self.raw, std::mem::take(&mut self.handle));
        }
    }
}

/// Close `handle` without waiting for the answer. The request is sent right now: some servers
/// refuse to remove or rename an open file, and that may be the next request.
fn close_later(raw: &Arc<RawSftpSession>, handle: SftpHandle) {
    if let Ok(runtime) = tokio::runtime::Handle::try_current() {
        let raw = Arc::clone(raw);
        let mut closing = Box::pin(async move { raw.close(handle).await.map(drop) });
        let mut cx = Context::from_waker(Waker::noop());
        if closing.as_mut().poll(&mut cx).is_pending() {
            runtime.spawn(closing);
        }
    }
}

/// The contents of a file, block after block.
pub struct Blocks<'a> {
    file: &'a RemoteFile,
    /// Where the next request starts.
    next: u64,
    expected_end: u64,
    /// Nothing is asked for past this.
    limit: u64,
    /// Each block, with the length that was asked for.
    reads: InFlight<(Vec<u8>, usize)>,
}

impl Blocks<'_> {
    /// Length of the next request, `None` when it is better to wait.
    fn next_len(&self) -> Option<usize> {
        let end = if self.next < self.expected_end {
            self.expected_end
        } else if self.next == self.expected_end || self.reads.requests.is_empty() {
            // The end is only certain once the server says so.
            self.limit
        } else {
            return None;
        };
        let left = end.min(self.limit).saturating_sub(self.next);
        let len = usize::try_from(left).map_or(self.file.block, |l| l.min(self.file.block));
        (len > 0).then_some(len)
    }

    /// The next block, `None` at the end of the file.
    pub async fn next(&mut self) -> SftpResult<Option<Vec<u8>>> {
        while !self.reads.is_full()
            && let Some(len) = self.next_len()
        {
            let (raw, handle) = (Arc::clone(&self.file.raw), self.file.handle.clone());
            let start = self.next;
            self.next += len as u64;
            self.reads.send(async move {
                let block = read_block(&raw, &handle, start, len).await?;
                Ok((block, len))
            });
        }
        let Some(answer) = self.reads.next().await else {
            return Ok(None);
        };
        let (block, asked) = answer?;
        if block.len() < asked {
            // End of the file: what was asked for past it is of no use.
            self.limit = 0;
            self.reads.abandon();
        }
        Ok((!block.is_empty()).then_some(block))
    }
}

/// Read `len` bytes from `start`, fewer only at the end of the file: servers may answer with less
/// than they were asked for.
async fn read_block(
    raw: &RawSftpSession,
    handle: &SftpHandle,
    start: u64,
    len: usize,
) -> SftpResult<Vec<u8>> {
    let mut block = Vec::new();
    while block.len() < len {
        let left = len - block.len();
        let mut data = match raw
            .read(handle, start + block.len() as u64, left as u32)
            .await
        {
            Ok(answer) => answer.data,
            Err(SftpError::Status(s)) if s.status_code == StatusCode::Eof => break,
            Err(err) => return Err(err),
        };
        if data.is_empty() {
            break;
        }
        data.truncate(left);
        if block.is_empty() {
            block = data;
        } else {
            block.append(&mut data);
        }
    }
    Ok(block)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Play `answers` on a busy link with this round trip and time per block.
    /// Answers to a window that is always full.
    fn play(window: &mut Window, answers: usize, round_trip: u64, per_block: u64) {
        for _ in 0..answers {
            let took = round_trip + window.size as u64 * per_block;
            window.in_flight = window.size;
            window.answered_in(Duration::from_millis(took));
        }
    }

    #[test]
    fn a_fast_link_gets_a_full_window() {
        let mut window = Window::new();
        play(&mut window, 100, 50, 1);
        assert_eq!(window.size, MAX_IN_FLIGHT);
    }

    #[test]
    fn a_slow_link_keeps_a_short_queue() {
        let mut window = Window::new();
        window.answered_in(Duration::from_millis(300));
        play(&mut window, 100, 50, 250);
        assert!(window.size <= 2, "{}", window.size);
    }

    #[test]
    fn a_window_only_grows_when_it_is_used() {
        let shared = SharedWindow::default();
        let answer = |in_flight, took| {
            let mut window = shared.lock();
            window.in_flight = in_flight;
            window.answered_in(Duration::from_millis(took));
        };
        assert_eq!(shared.files_at_once(8), FIRST_IN_FLIGHT);
        // The ends of files, quick even on a slow link.
        for _ in 0..100 {
            answer(1, 40);
        }
        assert_eq!(shared.files_at_once(8), FIRST_IN_FLIGHT);
        for _ in 0..10 {
            answer(8, 2000);
        }
        assert_eq!(shared.files_at_once(8), 1);

        for _ in 0..10 {
            answer(8, 40);
        }
        assert_eq!(shared.files_at_once(8), 8);
        assert_eq!(shared.files_at_once(1), 1);
    }

    #[test]
    fn one_hiccup_does_not_empty_the_window() {
        let mut window = Window::new();
        play(&mut window, 100, 50, 1);
        play(&mut window, MAX_IN_FLIGHT, 3000, 1);
        assert_eq!(window.size, MAX_IN_FLIGHT / 2);
        play(&mut window, MAX_IN_FLIGHT, 50, 1);
        assert_eq!(window.size, MAX_IN_FLIGHT);
    }
}

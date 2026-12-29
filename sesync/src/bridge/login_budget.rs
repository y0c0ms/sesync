//! How much a connection may send before it has logged in. An upgrade, a hello and a login are a few kilobytes; the limit of
//! a message after that (1 MiB) would let strangers fill the memory, and give a parser megabytes of their choosing.

use std::io::{Error, ErrorKind};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;

const BEFORE_LOGIN: usize = 32 * 1024;

/// What the bridge knows of one connection's budget.
#[derive(Clone, Default)]
pub struct Budget(Arc<State>);

#[derive(Default)]
struct State {
    lifted: AtomicBool,
    spent: AtomicBool,
}

impl Budget {
    /// Logged in: from now on without a limit.
    pub fn lift(&self) {
        self.0.lifted.store(true, Ordering::Relaxed);
    }

    pub fn is_spent(&self) -> bool {
        self.0.spent.load(Ordering::Relaxed)
    }
}

/// A connection that ends when its budget is spent.
pub struct Metered {
    stream: TcpStream,
    left: usize,
    budget: Budget,
}

impl Metered {
    pub fn new(stream: TcpStream) -> (Metered, Budget) {
        let budget = Budget::default();
        (Metered { stream, left: BEFORE_LOGIN, budget: budget.clone() }, budget)
    }
}

impl AsyncRead for Metered {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> {
        if self.budget.0.lifted.load(Ordering::Relaxed) {
            return Pin::new(&mut self.stream).poll_read(cx, buf);
        }
        if self.left == 0 {
            self.budget.0.spent.store(true, Ordering::Relaxed);
            return Poll::Ready(Err(Error::new(ErrorKind::QuotaExceeded, "more than a login needs")));
        }
        let before = buf.filled().len();
        let read = Pin::new(&mut self.stream).poll_read(cx, buf);
        self.left = self.left.saturating_sub(buf.filled().len() - before);
        read
    }
}

impl AsyncWrite for Metered {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

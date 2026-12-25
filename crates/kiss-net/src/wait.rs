//! Waiting for the sockets of a [`Transfer`] in the reactor of Tokio.

use crate::curl::{Interest, READ, Socket, Transfer, WRITE};
use std::future::Future as _;
use std::io;
use std::os::fd::{AsRawFd as _, BorrowedFd, OwnedFd};
use std::pin::Pin;
use std::task::{Context, Poll, ready};
use std::time::Duration;
use tokio::io::unix::AsyncFd;
use tokio::time::{Instant, Sleep};

/// A transfer with what its owner has to wait for. The sockets are in the reactor only while a
/// request runs, so an idle connection costs nothing and may move to another runtime.
pub(crate) struct Driver {
    watched: Vec<Watched>,
    timer: Option<Pin<Box<Sleep>>>,
    /// When curl wants to be called without news from a socket.
    due: Option<Instant>,
    transfer: Transfer,
}

struct Watched {
    birth: u32,
    io: AsyncFd<OwnedFd>,
}

impl Driver {
    pub fn new(transfer: Transfer) -> Self {
        Self {
            watched: Vec::new(),
            timer: None,
            due: None,
            transfer,
        }
    }

    pub fn transfer(&mut self) -> &mut Transfer {
        &mut self.transfer
    }

    /// Ends the request and gives the connection back.
    pub fn into_transfer(mut self) -> Transfer {
        self.watched.clear();
        self.transfer.end();
        self.transfer
    }

    /// Gives up the waiting and keeps the request, whose connection the caller now uses itself.
    pub fn into_raw(mut self) -> Transfer {
        self.watched.clear();
        self.transfer
    }

    /// Lets curl act on what happened, and waits when nothing did.
    pub fn poll_turn(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.transfer.timer() == Some(Duration::ZERO) {
            self.transfer.step_timer();
            self.after_step();
            return Poll::Ready(Ok(()));
        }
        self.watch()?;
        let mut acted = false;
        for at in (0..self.watched.len()).rev() {
            // A step for one socket can end another.
            let Some(watched) = self.watched.get(at) else {
                continue;
            };
            let birth = watched.birth;
            let Some(interest) = self.interest(birth) else {
                continue;
            };
            let mut readable = None;
            let mut writable = None;
            if interest.wants & READ != 0
                && let Poll::Ready(guard) = watched.io.poll_read_ready(cx)
            {
                readable = Some(guard?);
            }
            if interest.wants & WRITE != 0
                && let Poll::Ready(guard) = watched.io.poll_write_ready(cx)
            {
                writable = Some(guard?);
            }
            let events = c_mask(readable.is_some(), writable.is_some());
            if events == 0 {
                continue;
            }
            self.transfer.step(interest.socket, events);
            acted = true;
            // The reactor reports only changes, and curl may leave bytes in the socket. So a
            // socket counts as ready until the system says that it is not.
            let still = if self
                .transfer
                .sockets()
                .iter()
                .any(|open| open.birth == birth)
            {
                ready_now(&watched.io)
            } else {
                0
            };
            if still & READ == 0
                && let Some(mut guard) = readable
            {
                guard.clear_ready();
            }
            if still & WRITE == 0
                && let Some(mut guard) = writable
            {
                guard.clear_ready();
            }
            self.after_step();
        }
        if !acted && let Some(due) = self.due {
            let timer = self
                .timer
                .get_or_insert_with(|| Box::pin(tokio::time::sleep_until(due)));
            if timer.deadline() != due {
                timer.as_mut().reset(due);
            }
            ready!(timer.as_mut().poll(cx));
            self.transfer.step_timer();
            self.after_step();
            acted = true;
        }
        if acted {
            Poll::Ready(Ok(()))
        } else {
            Poll::Pending
        }
    }

    fn interest(&self, birth: u32) -> Option<Interest> {
        self.transfer
            .sockets()
            .iter()
            .copied()
            .find(|open| open.birth == birth)
    }

    fn after_step(&mut self) {
        self.due = self
            .transfer
            .timer()
            .and_then(|wait| Instant::now().checked_add(wait));
    }

    /// Puts the sockets that curl waits for into the reactor, and takes the others out.
    fn watch(&mut self) -> io::Result<()> {
        // A socket that curl has closed goes here, because its duplicate still holds it open.
        let open = self.transfer.sockets();
        self.watched
            .retain(|watched| open.iter().any(|open| open.birth == watched.birth));
        for interest in open {
            if self
                .watched
                .iter()
                .all(|watched| watched.birth != interest.birth)
            {
                self.watched.push(Watched {
                    birth: interest.birth,
                    io: register(interest.socket)?,
                });
            }
        }
        Ok(())
    }
}

fn c_mask(readable: bool, writable: bool) -> i32 {
    let read = if readable { READ } else { 0 };
    read | if writable { WRITE } else { 0 }
}

/// Puts a duplicate of a socket of curl into the reactor. curl closes some of its sockets without a
/// word. Another thread can get the number of such a socket at once, and taking the old one out of the
/// reactor would then take out the new one. Nobody else has the number of the duplicate.
pub(crate) fn register(socket: Socket) -> io::Result<AsyncFd<OwnedFd>> {
    // SAFETY: curl has just named this socket, and it does not close it before the next call.
    let own = unsafe { BorrowedFd::borrow_raw(socket) }.try_clone_to_owned()?;
    // SAFETY: the value owns its descriptor and always gives the same one.
    unsafe { Ok(AsyncFd::register(own)?) }
}

/// What the socket could do at this moment without waiting.
pub(crate) fn ready_now(io: &AsyncFd<OwnedFd>) -> i32 {
    let mut state = libc::pollfd {
        fd: io.as_raw_fd(),
        events: libc::POLLIN | libc::POLLOUT,
        revents: 0,
    };
    // SAFETY: one valid entry, and a time limit of zero.
    let count = unsafe { libc::poll(&mut state, 1, 0) };
    if count <= 0 {
        return 0;
    }
    let failed = state.revents & (libc::POLLERR | libc::POLLHUP) != 0;
    c_mask(
        failed || state.revents & libc::POLLIN != 0,
        failed || state.revents & libc::POLLOUT != 0,
    )
}

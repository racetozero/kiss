//! Waiting for the sockets of a [`Transfer`] in the reactor of Tokio.

use crate::curl::{Interest, READ, Socket, Transfer, WRITE};
use rustix::event::{PollFd, PollFlags, Timespec};
use std::future::Future as _;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll, ready};
use std::time::Duration;
use tokio::net::TcpStream;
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
    io: Watch,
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
            let events = watched.io.poll_ready(cx, interest.wants)?;
            if events == 0 {
                continue;
            }
            self.transfer.step(interest.socket, events);
            acted = true;
            if self.interest(birth).is_some() {
                self.watched[at].io.settle(events);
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
                    io: Watch::new(interest.socket)?,
                });
            }
        }
        Ok(())
    }
}

/// A duplicate of a socket of curl in the reactor. curl closes some of its sockets without a word.
/// Another thread can get the number of such a socket at once, and taking the old one out of the
/// reactor would then take out the new one. Nobody else has the number of the duplicate.
///
/// It is a `TcpStream` because Tokio watches that on every system. Nothing reads or writes through
/// it, so it may also hold the other kinds of sockets that curl uses inside.
pub(crate) struct Watch(TcpStream);

impl Watch {
    pub fn new(socket: Socket) -> io::Result<Self> {
        // SAFETY: curl has just named this socket, and it does not close it before the next call.
        #[cfg(unix)]
        let own = unsafe { std::os::fd::BorrowedFd::borrow_raw(socket) }.try_clone_to_owned()?;
        // SAFETY: as above.
        #[cfg(windows)]
        let own = unsafe { std::os::windows::io::BorrowedSocket::borrow_raw(socket) }
            .try_clone_to_owned()?;
        let own = std::net::TcpStream::from(own);
        // Some curl versions let the socket that wakes them after a name lookup block.
        own.set_nonblocking(true)?;
        TcpStream::from_std(own).map(Self)
    }

    /// The part of `wants` that the socket can do. The task wakes for the rest.
    pub fn poll_ready(&self, cx: &mut Context<'_>, wants: i32) -> io::Result<i32> {
        let mut can = 0;
        if wants & READ != 0
            && let Poll::Ready(ready) = self.0.poll_read_ready(cx)
        {
            ready?;
            can |= READ;
        }
        if wants & WRITE != 0
            && let Poll::Ready(ready) = self.0.poll_write_ready(cx)
        {
            ready?;
            can |= WRITE;
        }
        Ok(can)
    }

    /// The reactor reports only changes, and curl may leave bytes in the socket. So a socket counts
    /// as ready until the system says that it is not.
    pub fn settle(&self, events: i32) {
        for (event, interest, flag) in [
            (READ, tokio::io::Interest::READABLE, PollFlags::IN),
            (WRITE, tokio::io::Interest::WRITABLE, PollFlags::OUT),
        ] {
            if events & event != 0 {
                let _ = self.0.try_io(interest, || {
                    let mut asked = [PollFd::new(&self.0, flag)];
                    let count = rustix::event::poll(&mut asked, Some(&Timespec::default()))?;
                    if count == 0 {
                        return Err(io::ErrorKind::WouldBlock.into());
                    }
                    Ok(())
                });
            }
        }
    }
}

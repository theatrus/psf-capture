// Original work for tomoshibi. Copyright (c) 2026 the tomoshibi
// contributors. Distributed under the BSD 3-Clause licence.

//! Runs a session on a thread of its own. Commands from any thread are
//! applied between frames; events go to every subscriber.
//!
//! A command that comes during the pause between frames does not shorten
//! it, unless it starts work on an idle session, which then takes a frame
//! at once.

use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::thread::{self, JoinHandle};

use crate::clock::Clock;
use crate::command::{Answer, Command, CommandError, Reply, Request};
use crate::event::EventRecord;
use crate::session::Session;

/// A way to talk to a running session. Clone it for each thread.
#[derive(Clone, Debug)]
pub struct Handle {
    tx: Sender<Request>,
}

impl Handle {
    /// Sends a command and waits for the reply.
    pub fn call(&self, command: Command) -> Result<Reply, CommandError> {
        self.call_ordered(command).result
    }

    /// Sends a command and waits for the reply, with the count of events
    /// sent by then.
    pub fn call_ordered(&self, command: Command) -> Answer {
        let stopped = Answer {
            result: Err(CommandError::Stopped),
            events_sent: 0,
        };
        let (tx, rx) = mpsc::channel();
        if self
            .tx
            .send(Request::Command {
                command,
                reply: Some(tx),
            })
            .is_err()
        {
            return stopped;
        }
        rx.recv().unwrap_or(stopped)
    }

    /// Sends a command without waiting.
    pub fn send(&self, command: Command) -> Result<(), CommandError> {
        self.tx
            .send(Request::Command {
                command,
                reply: None,
            })
            .map_err(|_| CommandError::Stopped)
    }

    /// Events from now on.
    pub fn subscribe(&self) -> Result<Receiver<EventRecord>, CommandError> {
        let (tx, rx) = mpsc::channel();
        self.tx
            .send(Request::Subscribe(tx))
            .map_err(|_| CommandError::Stopped)?;
        Ok(rx)
    }
}

/// A session running on its own thread.
pub struct Runner {
    handle: Handle,
    thread: JoinHandle<Session>,
}

impl Runner {
    pub fn spawn(session: Session, clock: Arc<dyn Clock>) -> Self {
        let (tx, rx) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("tomoshibi-session".into())
            .spawn(move || run(session, clock.as_ref(), &rx))
            .expect("could not start the session thread");
        Self {
            handle: Handle { tx },
            thread,
        }
    }

    pub fn handle(&self) -> Handle {
        self.handle.clone()
    }

    /// Whether the session has stopped, after a shutdown command.
    pub fn is_finished(&self) -> bool {
        self.thread.is_finished()
    }

    /// Waits for the session to stop, after a shutdown command, and gives
    /// it back.
    pub fn wait(self) -> Session {
        drop(self.handle);
        self.thread.join().expect("the session thread panicked")
    }

    /// Stops the session and gives it back.
    pub fn shutdown(self) -> Session {
        let _ = self.handle.call(Command::Shutdown);
        drop(self.handle);
        self.thread.join().expect("the session thread panicked")
    }
}

fn run(mut session: Session, clock: &dyn Clock, rx: &Receiver<Request>) -> Session {
    // when the next frame is due; None while idle
    let mut due: Option<u64> = None;
    loop {
        let got = match due.map(|d| d.saturating_sub(clock.now_ms())) {
            None => match rx.recv() {
                Ok(r) => Some(r),
                Err(_) => break,
            },
            Some(0) => match rx.try_recv() {
                Ok(r) => Some(r),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => break,
            },
            Some(ms) => match clock.wait_for(ms, rx) {
                Ok(r) => Some(r),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => break,
            },
        };
        match got {
            Some(Request::Subscribe(tx)) => session.add_subscriber(tx),
            Some(Request::Command { command, reply }) => {
                let shutdown = command == Command::Shutdown;
                let result = session.command(command);
                if let Some(reply) = reply {
                    let _ = reply.send(Answer {
                        result,
                        events_sent: session.events_sent(),
                    });
                }
                if shutdown {
                    break;
                }
                if !session.is_active() {
                    due = None;
                } else if due.is_none() {
                    due = Some(clock.now_ms());
                }
            }
            None => due = session.step().map(|ms| clock.now_ms() + ms),
        }
    }
    session
}

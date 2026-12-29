//! Roof motion with independent shutter readback.
//!
//! Whoever closes it answers for what is under it. This only tells the roof,
//! and believes that it is closed once it says so itself.

use crate::alpaca::{Alpaca, Answer};
use capture_types::{RoofState, SafetySource};
use std::future::Future;
use std::time::{Duration, Instant};

/// How often a roof that moves is asked how it stands.
const GLANCE: Duration = Duration::from_millis(500);

/// How long a roof has.
#[derive(Debug, Clone, Copy)]
pub struct RoofPace {
    /// To be closed, once it was told to.
    pub closes: Duration,
    /// To begin with it. One that is still open then did not listen.
    pub begins: Duration,
    /// To take the command. Some drivers answer only once the roof is
    /// closed, so no answer means nothing.
    pub answers: Duration,
}

impl Default for RoofPace {
    fn default() -> Self {
        Self {
            closes: Duration::from_secs(300),
            begins: Duration::from_secs(30),
            answers: Duration::from_secs(10),
        }
    }
}

enum Opening {
    Open(Instant),
    Closing,
    Stop(String),
}

/// A monitored roof.
pub struct Roof {
    alpaca: Alpaca,
    pace: RoofPace,
    name: String,
}

impl Roof {
    pub fn new(source: SafetySource, pace: RoofPace) -> Self {
        Self {
            name: source.name.clone(),
            alpaca: Alpaca::new(source),
            pace,
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// How it stands now.
    pub async fn state(&mut self) -> Result<RoofState, String> {
        match self.alpaca.ask().await {
            Answer::Reading(reading) => reading.roof.ok_or_else(|| "It is no roof".into()),
            Answer::Failed { why, .. } | Answer::Fault(why) => Err(why),
        }
    }

    /// Called only by the attended-opening supervisor.
    pub(super) async fn ready_to_open(&mut self) -> Result<(), String> {
        if self.state().await? != RoofState::Closed {
            return Err("Confirm the roof is closed".into());
        }
        self.alpaca.can_open().await?;
        if self.state().await? != RoofState::Closed {
            return Err("The shutter moved".into());
        }
        Ok(())
    }

    pub(super) async fn open(
        &mut self,
        stop: impl Future<Output = String>,
    ) -> Result<Instant, String> {
        let outcome = tokio::select! {
            biased;
            why = stop => Opening::Stop(why),
            () = tokio::time::sleep(self.pace.closes) => Opening::Stop("Opening timed out".into()),
            result = self.opens() => result,
        };
        let why = match outcome {
            Opening::Open(sent) => return Ok(sent),
            Opening::Closing => return Err("The roof is closing".into()),
            Opening::Stop(why) => why,
        };
        // A controller can start an independent weather close. Never
        // interrupt a known close in an attempt to stop opening.
        let view = tokio::time::timeout(Duration::from_millis(250), self.state()).await;
        if matches!(view, Ok(Ok(RoofState::Closing))) {
            return Err(format!("{why}. The roof is closing"));
        }
        if let Err(e) = self.alpaca.halt_shutter(self.pace.answers).await {
            return Err(format!("{why}. Check the roof. Stop unconfirmed. {e}"));
        }
        let state = tokio::time::timeout(self.pace.answers, self.state()).await;
        let check = match state {
            Ok(Ok(RoofState::Closed)) => "Roof closed",
            Ok(Ok(RoofState::Open)) => "Roof open",
            Ok(Ok(RoofState::Closing)) => "Roof closing",
            _ => "Check the roof. Stop unconfirmed",
        };
        Err(format!("{why}. {check}"))
    }

    async fn opens(&mut self) -> Opening {
        let began = Instant::now();
        let reply = self.alpaca.open_shutter(self.pace.answers).await;
        // A lost acknowledgement may still mean the shutter is moving.
        // A driver error is a refusal. Neither ever triggers a retry.
        if let Err(Answer::Fault(why)) = reply {
            return Opening::Stop(why);
        }
        let mut moving = false;
        loop {
            match self.state().await {
                Ok(RoofState::Open) => return Opening::Open(self.alpaca.sent),
                Ok(RoofState::Closing) => return Opening::Closing,
                Ok(RoofState::Opening) => moving = true,
                Ok(RoofState::Closed) if moving || began.elapsed() >= self.pace.begins => {
                    return Opening::Stop("The roof stayed closed".into());
                }
                Ok(RoofState::Closed) => {}
                Ok(RoofState::Error) => return Opening::Stop("Shutter fault".into()),
                Err(why) => return Opening::Stop(why),
            }
            tokio::time::sleep(GLANCE.min(self.pace.begins)).await;
        }
    }

    /// Closes it, and waits until it says that it is closed. If `stop` ends
    /// first, the roof is told to stop where it is, for the reason that it
    /// gives.
    pub async fn close(&mut self, stop: impl Future<Output = String>) -> Result<(), String> {
        let stopped = tokio::select! {
            biased;
            why = stop => why,
            done = self.closes() => return done,
        };
        Err(match self.alpaca.halt_shutter(self.pace.answers).await {
            Ok(()) => stopped,
            Err(e) => format!("{stopped}. It may go on closing: {e}"),
        })
    }

    async fn closes(&mut self) -> Result<(), String> {
        match self.state().await? {
            RoofState::Closed => return Ok(()),
            // someone else has told it
            RoofState::Closing => {}
            _ => self.alpaca.close_shutter(self.pace.answers).await?,
        }
        let told = Instant::now();
        loop {
            tokio::time::sleep(GLANCE.min(self.pace.begins)).await;
            let now = self.state().await;
            let late = told.elapsed() >= self.pace.closes;
            match now {
                Ok(RoofState::Closed) => return Ok(()),
                Ok(RoofState::Error) => {
                    return Err("It is stuck, or does not know how it stands".into());
                }
                Ok(RoofState::Open | RoofState::Opening) if told.elapsed() >= self.pace.begins => {
                    return Err("It was told to close, and does not".into());
                }
                Ok(_) if late => {
                    let seconds = self.pace.closes.as_secs();
                    return Err(format!("It is not closed after {seconds} s"));
                }
                // a driver may say nothing while its roof moves
                Err(why) if late => return Err(why),
                _ => {}
            }
        }
    }
}

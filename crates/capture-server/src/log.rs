//! The daemon's newest log lines, kept in memory, so that whoever looks
//! into a rig from elsewhere sees them without its terminal.

use serde::Serialize;
use std::collections::VecDeque;
use std::fmt::{Debug, Write};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};
use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::Context;

const LINES: usize = 5_000;
/// Longer lines are cut.
const LONGEST: usize = 4_000;

#[derive(Debug, Clone, Serialize)]
pub struct LogLine {
    /// Counts from 1, since the daemon started.
    pub seq: u64,
    pub at_ms: u64,
    /// `error`, `warn`, `info`, `debug` or `trace`.
    pub level: String,
    /// The part of the daemon that wrote it.
    pub target: String,
    /// The message, then its fields as `name=value`.
    pub text: String,
}

/// The lines, shared by the daemon's subscriber, which writes them, and
/// the API.
#[derive(Clone, Default)]
pub struct Log(Arc<Mutex<Lines>>);

#[derive(Default)]
struct Lines {
    last: u64,
    lines: VecDeque<LogLine>,
}

impl Log {
    fn lock(&self) -> MutexGuard<'_, Lines> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The newest `limit` lines after `after` that are at least as serious
    /// as `level`, oldest first.
    pub fn after(&self, after: u64, level: Level, limit: usize) -> Vec<LogLine> {
        let lines = self.lock();
        let newest = lines.lines.iter().rev();
        let mut found: Vec<_> = newest
            .take_while(|line| line.seq > after)
            .filter(|line| line.level.parse::<Level>().is_ok_and(|l| l <= level))
            .take(limit)
            .cloned()
            .collect();
        found.reverse();
        found
    }
}

/// What an event says.
#[derive(Default)]
struct Text {
    message: String,
    fields: String,
}

impl Visit for Text {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.record_debug(field, &format_args!("{value}"));
    }

    fn record_debug(&mut self, field: &Field, value: &dyn Debug) {
        // writing to a String cannot fail
        let _ = match field.name() {
            "message" => write!(self.message, "{value:?}"),
            name => write!(self.fields, " {name}={value:?}"),
        };
    }
}

impl<S: Subscriber> Layer<S> for Log {
    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        let mut said = Text::default();
        event.record(&mut said);
        let mut text = said.message + &said.fields;
        if text.len() > LONGEST {
            text.truncate(text.floor_char_boundary(LONGEST));
            text.push('…');
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let mut lines = self.lock();
        lines.last += 1;
        let line = LogLine {
            seq: lines.last,
            at_ms: now.map_or(0, |d| d.as_millis() as u64),
            level: event.metadata().level().to_string().to_lowercase(),
            target: event.metadata().target().into(),
            text: text.trim_start().into(),
        };
        if lines.lines.len() == LINES {
            lines.lines.pop_front();
        }
        lines.lines.push_back(line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tracing_subscriber::layer::SubscriberExt;

    #[test]
    fn it_keeps_the_newest_lines_with_their_fields() {
        let log = Log::default();
        let subscriber = tracing_subscriber::registry().with(log.clone());
        tracing::subscriber::with_default(subscriber, || {
            tracing::info!(device = "mount", steps = 3, "moved");
            tracing::warn!("late");
            tracing::debug!(why = "…".repeat(LONGEST), "long");
            tracing::error!(error = %"gone", "lost");
        });
        let texts = |after, level, limit| -> Vec<String> {
            let lines = log.after(after, level, limit);
            lines.into_iter().map(|l| l.text).collect()
        };
        assert_eq!(
            texts(0, Level::INFO, 9),
            ["moved device=mount steps=3", "late", "lost error=gone"]
        );
        assert_eq!(texts(0, Level::WARN, 1), ["lost error=gone"]);
        assert_eq!(texts(2, Level::INFO, 9), ["lost error=gone"]);
        assert!(texts(2, Level::TRACE, 9)[0].len() < LONGEST + 4);
        for _ in 0..LINES {
            log.lock().lines.pop_front();
        }
        assert!(texts(0, Level::TRACE, 9).is_empty());
    }
}

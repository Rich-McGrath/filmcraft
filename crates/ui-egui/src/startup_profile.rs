//! Opt-in Program monitor startup diagnostics. Only record elapsed time
//! and counts, never project details. Defer file I/O until transport stops.
use std::io::Write;
use web_time::Instant;

impl crate::Playback {
    pub(crate) fn trace_stack(&mut self, stack: &crate::stack_preview::Stack, total: i64) {
        if let Some(trace) = &mut self.startup {
            trace.stack(stack.committed(), total);
        }
    }

    pub(crate) fn trace_progress(&mut self, frame: impl FnOnce() -> i64) {
        if let Some(trace) = &mut self.startup {
            trace.progress(frame());
        }
    }
}

pub(crate) struct Trace {
    path: std::ffi::OsString,
    start: Instant,
    origin: i64,
    committed: usize,
    total: usize,
    events: Vec<(&'static str, u128, usize, usize)>,
}

impl Trace {
    pub(crate) fn begin() -> Option<Box<Self>> {
        let mut path = std::env::var_os("FILMCRAFT_STAGE_D").filter(|p| std::path::Path::new(p).is_absolute())?;
        path.push(".ui");
        let mut events = Vec::with_capacity(32);
        events.push(("play", 0, 0, 0));
        Some(Box::new(Self { path, start: Instant::now(), origin: 0, committed: 0, total: 0, events }))
    }

    pub(crate) fn origin(&mut self, frame: i64) {
        self.origin = frame;
    }

    fn record(&mut self, name: &'static str) {
        if self.events.len() < 256 {
            self.events.push((name, self.start.elapsed().as_micros(), self.committed, self.total));
        }
    }

    pub(crate) fn once(&mut self, name: &'static str) {
        if !self.events.iter().any(|e| e.0 == name) {
            self.record(name);
        }
    }

    pub(crate) fn stack(&mut self, committed: usize, total: i64) {
        let previous = self.committed;
        self.total = total.max(0) as usize;
        self.committed = committed;
        self.once("stack");
        if committed == 0 {
            return;
        }
        self.once("first_commit");
        if committed / 30 > previous / 30 {
            self.record("prefix");
        }
        if committed == self.total {
            self.once("full");
        }
    }

    pub(crate) fn progress(&mut self, frame: i64) {
        if frame != self.origin {
            self.once("first_progress");
        }
    }

    pub(crate) fn view(&mut self, frame: i64) {
        self.once("first_exact_view");
        if frame != self.origin {
            self.once("first_moving_view");
        }
    }
}

impl Drop for Trace {
    fn drop(&mut self) {
        // One transport segment per process prefix. Never overwrite another trace.
        self.events.push(("stop", self.start.elapsed().as_micros(), self.committed, self.total));
        let Ok(file) = std::fs::File::create_new(&self.path) else { return };
        let mut out = std::io::BufWriter::new(file);
        for (event, us, committed, total) in &self.events {
            let _ = writeln!(out, "{event},{us},{committed},{total}");
        }
    }
}

//! Console output plus optional JSON-lines log.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::time::Instant;

use anyhow::{Context, Result};
use hidpp::Report;

pub struct Out {
    t0: Instant,
    json: Option<BufWriter<File>>,
}

impl Out {
    pub fn new(json: Option<&Path>) -> Result<Out> {
        let json = match json {
            Some(p) => Some(BufWriter::new(
                File::create(p).with_context(|| format!("create {}", p.display()))?,
            )),
            None => None,
        };
        Ok(Out {
            t0: Instant::now(),
            json,
        })
    }

    fn secs(&self, at: Instant) -> f64 {
        at.saturating_duration_since(self.t0).as_secs_f64()
    }

    /// Plain informational line.
    pub fn line(&mut self, msg: impl AsRef<str>) {
        let msg = msg.as_ref();
        println!("{msg}");
        self.json(Instant::now(), "info", None, msg);
    }

    /// Timestamped received report.
    pub fn rx(&mut self, at: Instant, r: &Report, note: &str) {
        println!("{:9.3} RX {}  {note}", self.secs(at), r.hex());
        self.json(at, "rx", Some(r), note);
    }

    /// Timestamped sent report.
    pub fn tx(&mut self, r: &Report, note: &str) {
        let at = Instant::now();
        println!("{:9.3} TX {}  {note}", self.secs(at), r.hex());
        self.json(at, "tx", Some(r), note);
    }

    /// Timestamped note without a report.
    pub fn note(&mut self, msg: impl AsRef<str>) {
        let at = Instant::now();
        println!("{:9.3} -- {}", self.secs(at), msg.as_ref());
        self.json(at, "note", None, msg.as_ref());
    }

    fn json(&mut self, at: Instant, kind: &str, r: Option<&Report>, msg: &str) {
        let t = self.secs(at);
        let Some(w) = self.json.as_mut() else { return };
        let hex = r
            .map(|r| format!(",\"hex\":\"{}\"", r.hex()))
            .unwrap_or_default();
        let _ = writeln!(
            w,
            "{{\"t\":{t:.3},\"kind\":\"{kind}\"{hex},\"msg\":\"{}\"}}",
            escape(msg)
        );
    }

    pub fn flush(&mut self) {
        if let Some(w) = self.json.as_mut() {
            let _ = w.flush();
        }
    }
}

impl Drop for Out {
    fn drop(&mut self) {
        self.flush();
    }
}

fn escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o
}

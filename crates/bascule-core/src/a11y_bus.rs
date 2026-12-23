//! The browser's pages on Linux's accessibility bus (AT-SPI), read and pressed by a helper in Python
//! (`a11y_linux.py`), for the steps of `a11y_flow.rs`. One helper serves a move; it ends with it.

use super::flow::{Control, Desktop, Kind, Page};
use super::{pythons, Browser, NO_ANSWER, NO_BINDINGS, NO_PYTHON, SCRIPT};
use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::time::Duration;

/// Longer than any answer takes: a bus that stops answering must not hold a move.
const PATIENCE: Duration = Duration::from_secs(25);

/// Reads the script from its input, before the requests that follow it there.
const START: &str =
    "import sys; exec(sys.stdin.buffer.read(int(sys.argv.pop(1))).decode(), {'__name__': '__main__'})";

pub(crate) struct Bus {
    child: Child,
    input: ChildStdin,
    answers: Receiver<String>,
    lost: Option<String>,
    /// `BASCULE_A11Y_DEBUG`: what is asked and answered is traced.
    debug: bool,
}

impl Bus {
    pub(crate) fn new(browser: &Browser) -> Result<Bus> {
        Self::with(&pythons(), browser)
    }

    /// With the first of these programs that has the bindings.
    pub(super) fn with(programs: &[PathBuf], browser: &Browser) -> Result<Bus> {
        let mut last = Err(anyhow::anyhow!(NO_PYTHON));
        for program in programs {
            last = Self::start(program, browser);
            let why = last.as_ref().ok().and_then(|b| b.lost.as_deref());
            if !why.is_some_and(|e| e.starts_with(NO_BINDINGS)) {
                break;
            }
        }
        last
    }

    fn start(python: &Path, browser: &Browser) -> Result<Bus> {
        let mut c = Command::new(python);
        if !browser.pids.is_empty() {
            let pids: Vec<String> = browser.pids.iter().map(u32::to_string).collect();
            c.env("BASCULE_A11Y_PIDS", pids.join(","));
        }
        let debug = std::env::var_os("BASCULE_A11Y_DEBUG").is_some();
        let mut child = c
            .args(["-I", "-c", START, &SCRIPT.len().to_string(), "serve"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(if debug {
                Stdio::inherit()
            } else {
                Stdio::null()
            })
            .spawn()
            .context(NO_PYTHON)?;
        let mut input = child.stdin.take().context("stdin")?;
        input.write_all(SCRIPT.as_bytes())?;
        input.flush()?;
        let out = child.stdout.take().context("stdout")?;
        let (tx, answers) = channel();
        crate::alive::spawn("accessibility", move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        })?;
        let mut bus = Bus {
            child,
            input,
            answers,
            lost: None,
            debug,
        };
        // It says that it is there, or why it cannot be.
        bus.hear("start", true);
        Ok(bus)
    }

    fn ask(&mut self, request: Value) -> Value {
        if self.lost.is_some() {
            return Value::Null;
        }
        let sent = writeln!(self.input, "{request}").and_then(|_| self.input.flush());
        self.hear(&request.to_string(), sent.is_ok())
    }

    /// Its next answer; `runs`: it was still there to be asked.
    fn hear(&mut self, asked: &str, runs: bool) -> Value {
        // One that has ended may have said why.
        let wait = if runs {
            PATIENCE
        } else {
            Duration::from_secs(1)
        };
        let answer = match self.answers.recv_timeout(wait) {
            Ok(l) => serde_json::from_str::<Value>(&l).unwrap_or_default(),
            Err(RecvTimeoutError::Timeout) if runs => {
                self.lost = Some(NO_ANSWER.into());
                return Value::Null;
            }
            Err(_) => Value::Null,
        };
        if self.debug {
            let said: String = answer.to_string().chars().take(600).collect();
            eprintln!("a11y: {} {asked} -> {said}", crate::observe::now_ms());
        }
        if let Some(a) = answer.get("a") {
            return a.clone();
        }
        // It said why it ended, or nothing.
        let why = answer["error"].as_str();
        self.lost = Some(
            why.unwrap_or("no answer from the accessibility helper")
                .into(),
        );
        Value::Null
    }
}

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Desktop for Bus {
    /// A node's number, in the helper.
    type Node = i64;

    fn browsers(&mut self) -> bool {
        self.ask(json!({"do": "browsers"})) == true
    }

    fn documents(&mut self) -> Vec<(i64, String)> {
        let all = self.ask(json!({"do": "documents"}));
        let one = |d: &Value| Some((d[0].as_i64()?, d[1].as_str()?.to_string()));
        all.as_array()
            .into_iter()
            .flatten()
            .filter_map(one)
            .collect()
    }

    fn page(&mut self, doc: &i64) -> Page<i64> {
        let v = self.ask(json!({"do": "page", "node": doc}));
        let control = |c: &Value| {
            Some(Control {
                node: c[0].as_i64()?,
                kind: match c[1].as_str()? {
                    "item" => Kind::MenuItem,
                    "menu" => Kind::MenuButton,
                    _ => Kind::Button,
                },
                name: c[2].as_str()?.to_string(),
            })
        };
        let all = v["controls"].as_array();
        Page {
            controls: all.into_iter().flatten().filter_map(control).collect(),
            text: v["text"].as_str().unwrap_or("").to_lowercase(),
        }
    }

    fn press(&mut self, node: &i64) -> bool {
        self.ask(json!({"do": "press", "node": node})) == true
    }

    fn broken(&self) -> Option<String> {
        self.lost.clone()
    }
}

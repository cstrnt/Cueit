use std::process::{Child, Command, Stdio};
use std::time::Instant;

#[derive(Default)]
pub struct Transport {
    child: Option<Child>,
    started: Option<Instant>,
    position: f64,
}

impl Transport {
    pub fn position(&self) -> f64 {
        self.position
            + self
                .started
                .map_or(0.0, |time| time.elapsed().as_secs_f64())
    }

    pub fn playing(&self) -> bool {
        self.child.is_some()
    }

    pub fn pause(&mut self) {
        let position = self.position();
        self.seek(position);
    }

    pub fn seek(&mut self, position: f64) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.started = None;
        self.position = position.max(0.0);
    }

    pub fn play(&mut self, file: &str) -> std::io::Result<()> {
        self.child = Some(
            Command::new("ffplay")
                .args([
                    "-hide_banner",
                    "-loglevel",
                    "error",
                    "-nodisp",
                    "-autoexit",
                    "-ss",
                ])
                .arg(format!("{:.3}", self.position))
                .arg("-i")
                .arg(file)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?,
        );
        self.started = Some(Instant::now());
        Ok(())
    }

    /// Returns an error when the player's subprocess died abnormally.
    pub fn poll(&mut self, duration: f64) -> bool {
        let expired = self.position() >= duration;
        let result = self.child.as_mut().map(Child::try_wait);
        match result {
            Some(Ok(Some(status))) => {
                self.seek(if status.success() {
                    duration
                } else {
                    self.position().min(duration)
                });
                !status.success()
            }
            Some(Err(_)) => {
                self.pause();
                true
            }
            _ if expired => {
                self.seek(duration);
                false
            }
            _ => false,
        }
    }
}

impl Drop for Transport {
    fn drop(&mut self) {
        self.seek(0.0);
    }
}

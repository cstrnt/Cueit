use cueit_core::types::{Cue, TrackData};
use serde::Deserialize;
use std::{
    env, fs,
    io::Read,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const RUNNER: &str = include_str!("../resources/cue-detr/runner.py");
const RESULT_LIMIT: u64 = 64 * 1024;
const MAX_TRACK_SECONDS: f64 = 900.;
const TIMEOUT: Duration = Duration::from_secs(120);
const SEPARATION_SECONDS: f64 = 0.35;
const MIN_TAIL_SECONDS: f64 = 0.25;
const MAX_HOT_CUES: usize = 8;
const MAX_SUGGESTIONS: usize = 16;

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Suggestion {
    pub seconds: f64,
    pub score: f64,
}

#[derive(Default)]
pub enum Lane {
    #[default]
    Idle,
    Running,
    Ready(Vec<Suggestion>),
    Failed(String),
}

impl Lane {
    pub fn pending(&self) -> &[Suggestion] {
        match self {
            Self::Ready(rows) => rows,
            _ => &[],
        }
    }

    pub fn can_run(&self) -> bool {
        matches!(self, Self::Idle | Self::Failed(_))
    }

    pub fn finish_for(
        &mut self,
        entry_path: &str,
        requested_path: &str,
        result: Result<Vec<Suggestion>, String>,
    ) -> bool {
        if entry_path != requested_path || !matches!(self, Self::Running) {
            return false;
        }
        *self = match result {
            Ok(rows) => Self::Ready(rows),
            Err(error) => Self::Failed(error),
        };
        true
    }

    pub fn dismiss(&mut self, seconds: f64) -> bool {
        if let Self::Ready(rows) = self {
            if let Some(position) = proposal_index(rows, seconds) {
                rows.remove(position);
                return true;
            }
        }
        false
    }

    pub fn accept(&mut self, track: &mut TrackData, seconds: f64) -> Result<(), &'static str> {
        let Self::Ready(rows) = self else {
            return Err("That suggestion is no longer available.");
        };
        let Some(position) = proposal_index(rows, seconds) else {
            return Err("That suggestion is no longer available.");
        };
        check_accept(track, seconds)?;
        // Append rather than re-sort: existing cues keep their pads and names.
        track
            .cues
            .push(Cue::new("CUE-DETR cue", rows[position].seconds, "#B7A7FF"));
        rows.remove(position);
        Ok(())
    }
}

fn proposal_index(rows: &[Suggestion], seconds: f64) -> Option<usize> {
    rows.iter().position(|row| row.seconds == seconds)
}

pub fn check_accept(track: &TrackData, seconds: f64) -> Result<(), &'static str> {
    if !seconds.is_finite() || !(0. ..track.analysis.duration).contains(&seconds) {
        return Err("This suggestion is not within the track.");
    }
    if track.cues.len() >= MAX_HOT_CUES {
        return Err("All eight hot cue slots are in use.");
    }
    if track
        .cues
        .iter()
        .any(|cue| (cue.time - seconds).abs() < SEPARATION_SECONDS)
    {
        return Err("A hot cue is already close to this suggestion.");
    }
    Ok(())
}

#[derive(Deserialize)]
struct RunnerResult {
    suggestions: Option<Vec<Suggestion>>,
    error: Option<String>,
}

pub fn run(path: &str, duration: f64) -> Result<Vec<Suggestion>, String> {
    if !duration.is_finite() || !(1. ..=MAX_TRACK_SECONDS).contains(&duration) {
        return Err("CUE-DETR supports analyzed tracks from 1 second to 15 minutes.".into());
    }
    let python = configured_path("CUEIT_CUE_DETR_PYTHON", Path::is_file)?;
    let assets = configured_path("CUEIT_CUE_DETR_ASSETS", Path::is_dir)?;
    let audio = fs::canonicalize(path).map_err(|error| format!("Could not find audio: {error}"))?;
    run_local(&python, &assets, &audio, duration, TIMEOUT)
}

fn configured_path(name: &str, accepts: impl Fn(&Path) -> bool) -> Result<PathBuf, String> {
    let path = env::var_os(name).map(PathBuf::from).ok_or_else(|| {
        format!("Set {name} to the absolute local path. See the CUE-DETR setup in the README.")
    })?;
    if !path.is_absolute() || !accepts(&path) {
        return Err(format!("{name} does not point to the expected local path."));
    }
    // Preserve the venv interpreter symlink path; its parent identifies the venv.
    Ok(path)
}

fn run_local(
    python: &Path,
    assets: &Path,
    audio: &Path,
    duration: f64,
    timeout: Duration,
) -> Result<Vec<Suggestion>, String> {
    let scratch = tempfile::Builder::new()
        .prefix("cueit-detr-")
        .tempdir()
        .map_err(|error| format!("Could not create a private suggestion folder: {error}"))?;
    let script = scratch.path().join("runner.py");
    let output = scratch.path().join("result.json");
    fs::write(&script, RUNNER).map_err(|error| format!("Could not stage local runner: {error}"))?;
    let child = Command::new(python)
        .args(["-I", "-B"])
        .arg(&script)
        .arg("--assets")
        .arg(assets)
        .arg("--audio")
        .arg(audio)
        .arg("--output")
        .arg(&output)
        .current_dir(scratch.path())
        .env("HF_HUB_OFFLINE", "1")
        .env("TRANSFORMERS_OFFLINE", "1")
        .env("HF_HUB_DISABLE_TELEMETRY", "1")
        .env("MPLCONFIGDIR", scratch.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("Could not start the configured Python: {error}"))?;
    wait_for_runner(child, timeout)?;
    if !output.is_file() {
        return Err(
            "Local CUE-DETR returned no result. Check the README setup and local weights.".into(),
        );
    }
    let mut buffer = Vec::new();
    fs::File::open(output)
        .and_then(|f| f.take(RESULT_LIMIT + 1).read_to_end(&mut buffer))
        .map_err(|error| format!("Could not read the proposal file: {error}"))?;
    if buffer.len() as u64 > RESULT_LIMIT {
        return Err("The local CUE-DETR result exceeded its size limit.".into());
    }
    let result: RunnerResult = serde_json::from_slice(&buffer)
        .map_err(|_| "The local CUE-DETR result was not valid JSON.")?;
    match (result.suggestions, result.error) {
        (Some(rows), None) => sanitize(rows, duration),
        (None, Some(error)) => Err(error.chars().take(400).collect()),
        _ => Err("The local CUE-DETR response did not contain a result.".into()),
    }
}

fn wait_for_runner(mut child: Child, timeout: Duration) -> Result<(), String> {
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => {
                return Err(format!(
                    "CUE-DETR runner exited with {status}. Check your Python setup."
                ));
            }
            Ok(None) if start.elapsed() < timeout => thread::sleep(Duration::from_millis(30)),
            result => {
                let _ = child.kill();
                let _ = child.wait();
                return match result {
                    Err(error) => Err(format!("Could not wait for CUE-DETR: {error}")),
                    _ => Err("Local CUE-DETR timed out. Existing cues were not changed.".into()),
                };
            }
        }
    }
}

fn sanitize(mut rows: Vec<Suggestion>, duration: f64) -> Result<Vec<Suggestion>, String> {
    if rows.iter().any(|row| {
        !row.seconds.is_finite() || !row.score.is_finite() || !(0.90..=1.0).contains(&row.score)
    }) {
        return Err("The CUE-DETR result contained invalid times or relative scores.".into());
    }
    rows.retain(|row| (0. ..=duration - MIN_TAIL_SECONDS).contains(&row.seconds));
    rows.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut display = Vec::<Suggestion>::new();
    for row in rows {
        if display
            .iter()
            .all(|other| (row.seconds - other.seconds).abs() >= SEPARATION_SECONDS)
        {
            display.push(row);
        }
        if display.len() == MAX_SUGGESTIONS {
            break;
        }
    }
    display.sort_by(|a, b| a.seconds.total_cmp(&b.seconds));
    Ok(display)
}

#[cfg(test)]
mod tests {
    use super::{Lane, Suggestion, sanitize};
    use cueit_core::types::{AnalysisResult, Cue, TrackData};

    fn track() -> TrackData {
        TrackData {
            path: "test.wav".into(),
            analysis: AnalysisResult {
                duration: 60.,
                ..Default::default()
            },
            cues: vec![Cue::new("Manually edited", 10., "#FF0000")],
        }
    }

    fn proposal(seconds: f64, score: f64) -> Suggestion {
        Suggestion { seconds, score }
    }

    #[test]
    fn keeps_strongest_neighbor_and_drops_end_artifact() {
        let input = vec![
            proposal(10., 0.91),
            proposal(10.13, 0.98),
            proposal(11., 0.95),
            proposal(59.87, 1.),
            proposal(-0.2, 0.96),
        ];
        assert_eq!(
            sanitize(input, 60.).unwrap(),
            [proposal(10.13, 0.98), proposal(11., 0.95)]
        );
        assert!(sanitize(vec![proposal(5., 1.01)], 60.).is_err());
    }

    #[test]
    fn lane_neither_overwrites_nor_reorders_existing_cues_or_allows_stale_candidates() {
        let mut track = track();
        let original = track.cues.clone();
        let mut lane = Lane::Ready(vec![
            proposal(5., 0.98),
            proposal(10.1, 0.97),
            proposal(15., 0.96),
        ]);
        assert_eq!(track.cues, original);
        assert!(lane.accept(&mut track, 10.1).is_err());
        assert!(lane.dismiss(15.));
        assert!(lane.accept(&mut track, 15.).is_err());
        assert_eq!(track.cues, original);
        lane.accept(&mut track, 5.).unwrap();
        assert_eq!(track.cues[0], original[0]);
        assert_eq!(track.cues[1].time, 5.);
        assert!(lane.accept(&mut track, 5.).is_err());
    }

    #[test]
    fn cannot_accept_at_capacity_keeps_candidate() {
        let mut track = track();
        for index in 1..8 {
            track
                .cues
                .push(Cue::new("Existing", 10. + index as f64, "#FF0000"));
        }
        let mut lane = Lane::Ready(vec![proposal(6., 1.)]);
        assert!(lane.accept(&mut track, 6.).is_err());
        assert_eq!(track.cues.len(), 8);
        assert_eq!(lane.pending().len(), 1);
    }

    #[test]
    fn result_binds_to_original_entry_even_if_another_is_selected() {
        let mut original = Lane::Running;
        let mut selected = Lane::Idle;
        let predictions = vec![proposal(5., 0.99)];
        assert!(!selected.finish_for("selected.wav", "original.wav", Ok(predictions.clone())));
        assert!(original.finish_for("original.wav", "original.wav", Ok(predictions)));
        assert!(selected.pending().is_empty());
        assert_eq!(original.pending()[0].seconds, 5.);
    }

    #[test]
    #[ignore = "requires the pinned CUE-DETR Python environment, assets and a local test fixture"]
    fn real_local_runner_keeps_candidates_out_of_hot_cues_until_accept() {
        let path = std::env::var("CUEIT_CUE_DETR_TEST_AUDIO").unwrap();
        let mut track = cueit_core::batch::analyze_one(&path, true).unwrap();
        let original = track.cues.clone();
        let rows = super::run(&path, track.analysis.duration).unwrap();
        assert!(!rows.is_empty());
        let mut lane = Lane::Ready(rows);
        assert_eq!(track.cues, original);
        let seconds = lane
            .pending()
            .iter()
            .find(|row| super::check_accept(&track, row.seconds).is_ok())
            .expect("fixture did not produce any addable proposals")
            .seconds;
        lane.accept(&mut track, seconds).unwrap();
        assert_eq!(&track.cues[..original.len()], &original);
        assert_eq!(track.cues[original.len()].time, seconds);
    }
}

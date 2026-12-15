//! Optional, explicit CPU-only Beat This integration. The model supplies
//! downbeat timing, not section or drop classification.
use cueit_core::{cue::infer_cues, types::TrackData};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const CHECKPOINT_SHA256: &str = "6074be2c4d490c5f6101fcc374a1ec72ae93456e23bb6019783b849f5dc7d47b";
const MAX_CHECKPOINT_BYTES: u64 = 10 * 1024 * 1024;
const MAX_TSV_BYTES: u64 = 1024 * 1024;
const MAX_INFERENCE: Duration = Duration::from_secs(90);

pub struct NeuralCues {
    executable: PathBuf,
    checkpoint: tempfile::TempDir,
}

pub enum CueSource {
    Dsp,
    BeatThis,
    Fallback(String),
}

impl CueSource {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Dsp => "DSP",
            Self::BeatThis => "BEAT THIS! · CUE TIMING",
            Self::Fallback(_) => "DSP · NEURAL FALLBACK",
        }
    }
}

impl NeuralCues {
    pub fn prepare() -> Result<Self, String> {
        let executable = local_file("CUEIT_BEAT_THIS_BIN")?;
        let source = local_file("CUEIT_BEAT_THIS_MODEL")?;
        Self::prepare_files(executable, &source)
    }

    fn prepare_files(executable: PathBuf, source: &Path) -> Result<Self, String> {
        // Never pass a remote URL, short name, or a volatile original path to
        // the upstream loader (whose FileNotFoundError path tries to download).
        let contents = read_limited(source, MAX_CHECKPOINT_BYTES)
            .map_err(|error| format!("Cannot read local checkpoint: {error}"))?;
        if Sha256::digest(&contents)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
            != CHECKPOINT_SHA256
        {
            return Err(
                "Checkpoint checksum does not match the supported official small0 model.".into(),
            );
        }
        let checkpoint = tempfile::Builder::new()
            .prefix("cueit-small0-")
            .tempdir()
            .map_err(|error| format!("Could not make a private model folder: {error}"))?;
        fs::write(checkpoint.path().join("small0.ckpt"), contents)
            .map_err(|error| format!("Could not stage the local checkpoint: {error}"))?;
        Ok(Self {
            executable,
            checkpoint,
        })
    }

    pub fn suggest(&self, track: &mut TrackData) -> CueSource {
        let duration = track.analysis.duration;
        let result = fs::canonicalize(&track.path)
            .map_err(|error| format!("Could not resolve the audio file path: {error}"))
            .and_then(|path| {
                detect(
                    &self.executable,
                    &self.checkpoint.path().join("small0.ckpt"),
                    &path,
                    duration,
                    MAX_INFERENCE,
                )
            });
        match result {
            Ok(downbeats) => {
                replace_suggestions(track, downbeats);
                CueSource::BeatThis
            }
            Err(error) => CueSource::Fallback(error),
        }
    }
}

fn replace_suggestions(track: &mut TrackData, downbeats: Vec<f64>) {
    // Inference does not change DSP analysis, beats, BPM, key, or export grid.
    // Use the neural grid only for proposing cues.
    let mut for_cues = track.analysis.clone();
    for_cues.downbeats = downbeats;
    track.cues = infer_cues(&for_cues, true).cues;
}

fn local_file(name: &str) -> Result<PathBuf, String> {
    let path = env::var_os(name)
        .map(PathBuf::from)
        .ok_or_else(|| format!("Set {name} to the absolute path of a local file."))?;
    if !path.is_absolute() || !path.is_file() {
        return Err(format!(
            "{name} must point to an existing absolute local file."
        ));
    }
    fs::canonicalize(&path).map_err(|error| format!("Invalid {name}: {error}"))
}

fn read_limited(path: &Path, max: u64) -> io::Result<Vec<u8>> {
    if !path.is_file() {
        return Err(io::Error::other("expected a regular file"));
    }
    let mut buffer = Vec::new();
    fs::File::open(path)?
        .take(max + 1)
        .read_to_end(&mut buffer)?;
    if buffer.len() as u64 > max {
        return Err(io::Error::other("file exceeded the size limit"));
    }
    Ok(buffer)
}

fn detect(
    executable: &Path,
    model: &Path,
    input: &Path,
    duration: f64,
    timeout: Duration,
) -> Result<Vec<f64>, String> {
    let scratch = tempfile::Builder::new()
        .prefix("cueit-beats-")
        .tempdir()
        .map_err(|error| format!("Could not create a private inference folder: {error}"))?;
    let output = scratch.path().join("grid.beats");
    let child = Command::new(executable)
        .args(["--gpu", "-1", "--no-dbn", "--model"])
        .arg(model)
        .arg("--output")
        .arg(&output)
        .arg("--")
        .arg(input)
        .env("OMP_NUM_THREADS", "2")
        .env("MKL_NUM_THREADS", "2")
        .env("TORCH_FORCE_WEIGHTS_ONLY_LOAD", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("Could not run local Beat This: {error}"))?;
    await_exit(child, timeout)?;
    let bytes = read_limited(&output, MAX_TSV_BYTES)
        .map_err(|error| format!("No usable Beat This output: {error}"))?;
    let tsv = std::str::from_utf8(&bytes).map_err(|_| "Beat This output was not UTF-8.")?;
    parse_grid(tsv, duration)
}

fn await_exit(mut child: Child, timeout: Duration) -> Result<(), String> {
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => return Err(format!("Beat This exited with {status}.")),
            Ok(None) if started.elapsed() < timeout => thread::sleep(Duration::from_millis(25)),
            failure => {
                let _ = child.kill();
                let _ = child.wait();
                return match failure {
                    Err(error) => Err(format!("Could not wait for Beat This: {error}")),
                    _ => Err("Beat This exceeded the inference time limit.".into()),
                };
            }
        }
    }
}

/// Reject broken or sparse predictions rather than letting them move hot cues.
fn parse_grid(tsv: &str, duration: f64) -> Result<Vec<f64>, String> {
    if !duration.is_finite() || duration <= 0. {
        return Err("No valid track duration for neural timings.".into());
    }
    let mut beats = Vec::<f64>::new();
    let mut downbeats = Vec::<f64>::new();
    let mut downbeat_indices = Vec::<usize>::new();
    for line in tsv.lines() {
        let Some((time, count)) = line.split_once('\t') else {
            return Err("Invalid Beat This TSV row.".into());
        };
        let time: f64 = time.parse().map_err(|_| "Invalid neural beat time.")?;
        let count: u32 = count.parse().map_err(|_| "Invalid neural beat number.")?;
        if !time.is_finite()
            || !(0.0..duration).contains(&time)
            || count == 0
            || beats.last().is_some_and(|last| time - last < 0.075)
        {
            return Err("Beat This timings were out of range or not strictly increasing.".into());
        }
        beats.push(time);
        if count == 1 {
            downbeats.push(time);
            downbeat_indices.push(beats.len() - 1);
        }
    }
    if beats.len() < 8 || downbeats.len() < 2 {
        return Err("Not enough beats or downbeats for reliable cue timing.".into());
    }
    // CueIt currently assumes 4/4 phrasing. Require plausible bars; a
    // common failure on percussion-only inputs is "every beat is a downbeat".
    let complete_bars = downbeat_indices.len() - 1;
    let bars_in_four = downbeat_indices
        .windows(2)
        .filter(|bar| bar[1] - bar[0] == 4)
        .count();
    if bars_in_four * 3 < complete_bars * 2 {
        return Err("Beat This did not find a consistent 4/4 downbeat phase.".into());
    }
    let mut intervals: Vec<f64> = beats.windows(2).map(|p| p[1] - p[0]).collect();
    intervals.sort_unstable_by(f64::total_cmp);
    let median = intervals[intervals.len() / 2];
    let span = beats[beats.len() - 1] - beats[0];
    if !(0.18..=1.5).contains(&median)
        || span < duration * 0.5
        || downbeats[0] - beats[0] > 4.0
        || beats[beats.len() - 1] - downbeats[downbeats.len() - 1] > 4.0
        || downbeats.windows(2).any(|p| p[1] - p[0] > 8.0)
    {
        return Err(
            "Beat This predicted an implausible tempo or incomplete downbeat coverage.".into(),
        );
    }
    Ok(downbeats)
}

#[cfg(test)]
mod tests {
    use super::{detect, parse_grid};
    use std::{fs, time::Duration};

    const GRID: &str = "0.5\t1\n1.0\t2\n1.5\t3\n2.0\t4\n2.5\t1\n3.0\t2\n3.5\t3\n4.0\t4\n";

    #[test]
    fn valid_numbers_select_only_downbeats() {
        assert_eq!(parse_grid(GRID, 5.).unwrap(), vec![0.5, 2.5]);
    }

    #[test]
    fn unusable_predictions_fail_closed() {
        assert!(parse_grid("", 5.).is_err());
        assert!(parse_grid(GRID, 4.).is_err());
        assert!(parse_grid(GRID, 99.).is_err());
        let every_beat_is_a_downbeat = GRID
            .lines()
            .map(|line| format!("{}\t1\n", line.split_once('\t').unwrap().0))
            .collect::<String>();
        assert!(
            parse_grid(&every_beat_is_a_downbeat, 5.)
                .unwrap_err()
                .contains("4/4")
        );

        for malformed in [
            "NaN\t1",
            "3.6\t0",
            "3.5\t4",
            "0.0\t1",
            "3.75,4",
            "3.75\t4\t1",
        ] {
            assert!(
                parse_grid(&GRID.replace("4.0\t4", malformed), 5.).is_err(),
                "{malformed}"
            );
        }
    }

    #[test]
    fn missing_or_unverified_local_checkpoint_never_reaches_a_subprocess() {
        let dir = tempfile::tempdir().unwrap();
        let checkpoint = dir.path().join("small0.ckpt");
        let binary = dir.path().join("never-invoked");
        let failure = super::NeuralCues::prepare_files(binary.clone(), &checkpoint)
            .err()
            .unwrap();
        assert!(failure.contains("Cannot read local checkpoint"));
        fs::write(&checkpoint, b"wrong bytes").unwrap();
        let failure = super::NeuralCues::prepare_files(binary, &checkpoint)
            .err()
            .unwrap();
        assert!(failure.contains("checksum"));
        assert_eq!(fs::read(&checkpoint).unwrap(), b"wrong bytes");
    }

    #[test]
    fn process_launch_errors_are_fallback_candidates() {
        let dir = tempfile::tempdir().unwrap();
        let err = detect(
            &dir.path().join("missing-handler"),
            dir.path(),
            dir.path(),
            5.,
            Duration::from_secs(1),
        )
        .unwrap_err();
        assert!(err.contains("Could not run local Beat This"));
    }

    #[cfg(unix)]
    #[test]
    fn subprocess_stages_output_and_passes_cpu_options_as_arguments() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let cli = dir.path().join("fake cli");
        let script = format!(
            "#!/bin/sh\n[ \"$1 $2 $3 $4 $6 $8\" = \"--gpu -1 --no-dbn --model --output --\" ] || exit 2\n[ \"$9\" = \"track path with spaces.wav\" ] || exit 3\nprintf '%s' '{GRID}' > \"$7\"\n"
        );
        fs::write(&cli, script).unwrap();
        fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
        let model = dir.path().join("local model");
        let result = detect(
            &cli,
            &model,
            std::path::Path::new("track path with spaces.wav"),
            5.,
            Duration::from_secs(1),
        )
        .unwrap();
        assert_eq!(result, vec![0.5, 2.5]);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn deadline_kills_a_stalled_runner() {
        use std::process::{Command, Stdio};
        let child = Command::new("sh")
            .args(["-c", "exec sleep 30"])
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let started = std::time::Instant::now();
        assert!(
            super::await_exit(child, Duration::from_millis(50))
                .unwrap_err()
                .contains("time limit")
        );
        assert!(started.elapsed() < Duration::from_secs(3));
    }
    #[test]
    fn accepted_grid_changes_cue_suggestions_not_export_analysis() {
        let grid = parse_grid(GRID, 5.).unwrap();
        let mut track = cueit_core::types::TrackData {
            path: "fixture.wav".into(),
            analysis: cueit_core::types::AnalysisResult {
                bpm: 120.,
                key: "C".into(),
                duration: 5.,
                downbeats: vec![0.2, 2.2],
                ..Default::default()
            },
            cues: vec![cueit_core::types::Cue::new("Intro", 0.2, "#FFFFFF")],
        };
        super::replace_suggestions(&mut track, grid);
        assert_eq!(track.cues[0].name, "Intro");
        assert_eq!(track.cues[0].time, 0.5);
        assert_eq!(track.analysis.bpm, 120.);
        assert_eq!(track.analysis.key, "C");
        assert_eq!(track.analysis.downbeats, [0.2, 2.2]);
    }

    #[test]
    #[ignore = "requires official local Beat This 1.1.0, small0, ffmpeg and a fixture WAV"]
    fn real_model_changes_only_cues_or_keeps_dsp_when_invalid() {
        let path = std::env::var("CUEIT_BEAT_THIS_TEST_AUDIO").unwrap();
        let mut track = cueit_core::batch::analyze_one(&path, true).unwrap();
        let bpm = track.analysis.bpm;
        let key = track.analysis.key.clone();
        let dsp_grid = track.analysis.downbeats.clone();
        let previous_cues = track.cues.clone();
        let detector = super::NeuralCues::prepare().unwrap();
        match detector.suggest(&mut track) {
            super::CueSource::BeatThis => {
                assert!(
                    std::env::var("CUEIT_BEAT_THIS_TEST_EXPECT_FALLBACK").is_err(),
                    "Degenerate fixture unexpectedly passed"
                );
                eprintln!("Accepted official model's 4/4 timing.");
            }
            super::CueSource::Fallback(error) => {
                assert!(
                    std::env::var("CUEIT_BEAT_THIS_TEST_EXPECT_FALLBACK").is_ok(),
                    "Neural result failed: {error}"
                );
                assert!(
                    error.contains("4/4"),
                    "Expected a real grid validation fallback, got: {error}"
                );
                assert_eq!(track.cues, previous_cues, "Fallback must preserve DSP cues");
                eprintln!("Real Beat This predictions safely rejected: {error}");
            }

            super::CueSource::Dsp => panic!("Neural inference did not run"),
        }
        assert!(!track.cues.is_empty());
        assert_eq!(track.analysis.bpm, bpm);
        assert_eq!(track.analysis.key, key);
        assert_eq!(track.analysis.downbeats, dsp_grid);
    }
}

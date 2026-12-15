use gpui_kit::{
    base::{Disableable as _, Selectable as _},
    prelude::FluentBuilder as _,
};
mod playback;
mod suggestions;

use cueit_core::{
    batch, exporters,
    types::{Cue, TrackData},
};
use gpui_kit::{
    component::{
        Theme, ThemeMode,
        button::{Button, ButtonVariants},
    },
    *,
};
use playback::Transport;
use std::{cell::Cell, path::Path, rc::Rc, sync::Arc, time::Duration};
use suggestions::Lane;

const BG: u32 = 0x101419;
const PANEL: u32 = 0x171d24;
const INSET: u32 = 0x11171e;
const INK: u32 = 0xe7eef4;
const DULL: u32 = 0x9caab7;
const LINE: u32 = 0x2a3642;
const TEAL: u32 = 0x62dfcf;
const AMBER: u32 = 0xf6ab74;
const VIOLET: u32 = 0xb7a7ff;

#[derive(Default)]
struct Deck {
    queue: Vec<Entry>,
    current: Option<usize>,
    busy: bool,
    picker_open: bool,
    done: usize,
    total: usize,
    notice: String,
    player: Transport,
    playback_epoch: u64,
    analyze_on_import: bool,
    suggest_on_analyze: bool,
    suggestion_running: bool,
    show_suggestions: bool,
    grid_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
}

struct Entry {
    path: String,
    data: Option<TrackData>,
    peaks: Arc<Vec<(f32, f32)>>,
    error: Option<String>,
    suggestions: Lane,
}

fn title(path: &str) -> String {
    Path::new(path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(path)
        .into()
}

fn timer(seconds: f64) -> String {
    let ms = (seconds.max(0.0) * 1000.) as u64;
    format!("{:02}:{:02}.{:03}", ms / 60_000, ms / 1000 % 60, ms % 1000)
}

fn peak_bins(data: &TrackData) -> Arc<Vec<(f32, f32)>> {
    let a = &data.analysis;
    let count = a.peak_maxs.len().min(a.peak_mins.len());
    let step = count.div_ceil(480).max(1);
    Arc::new(
        (0..count)
            .step_by(step)
            .map(|from| {
                let to = (from + step).min(count);
                (
                    a.peak_mins[from..to].iter().copied().fold(0., f64::min) as f32,
                    a.peak_maxs[from..to].iter().copied().fold(0., f64::max) as f32,
                )
            })
            .collect(),
    )
}

fn output_tracks(queue: &[Entry]) -> Vec<TrackData> {
    queue.iter().filter_map(|row| row.data.clone()).collect()
}

impl Deck {
    fn add_paths(&mut self, paths: Vec<String>, cx: &mut Context<Self>) {
        self.busy = true;
        self.notice = "Discovering audio files…".into();
        let task = cx.background_spawn(async move { batch::discover(&paths, false) });
        cx.spawn(async move |this, cx| {
            let mut found = task.await;
            found.sort();
            let _ = this.update(cx, |state, cx| {
                let mut known: std::collections::HashSet<_> =
                    state.queue.iter().map(|r| r.path.clone()).collect();
                let mut added = 0;
                for path in found {
                    if known.insert(path.clone()) {
                        state.queue.push(Entry {
                            path,
                            data: None,
                            peaks: Arc::default(),
                            error: None,
                            suggestions: Lane::Idle,
                        });
                        added += 1;
                    }
                }
                if state.current.is_none() && !state.queue.is_empty() {
                    state.current = Some(0);
                }
                state.busy = false;
                state.notice = if added > 0 {
                    format!("Queued {added} track(s). Select Analyze to find cues.")
                } else {
                    "No new supported audio files found.".into()
                };
                if std::mem::take(&mut state.analyze_on_import) {
                    state.analyze(cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn import(&mut self, folders: bool, cx: &mut Context<Self>) {
        if self.busy || self.picker_open {
            return;
        }
        self.picker_open = true;
        let answer = cx.prompt_for_paths(PathPromptOptions {
            files: !folders,
            directories: folders,
            multiple: true,
            prompt: Some(
                if folders {
                    "Choose music folders"
                } else {
                    "Choose audio tracks"
                }
                .into(),
            ),
        });
        cx.spawn(async move |this, cx| {
            let answer = answer.await;
            let _ = this.update(cx, |deck, cx| {
                deck.picker_open = false;
                match answer {
                    Ok(Ok(Some(paths))) => {
                        let paths = paths
                            .into_iter()
                            .filter_map(|p| p.into_os_string().into_string().ok())
                            .collect();
                        deck.add_paths(paths, cx);
                    }
                    Ok(Ok(None)) => (),
                    Ok(Err(err)) => deck.notice = format!("Could not open picker: {err}"),
                    Err(_) => deck.notice = "The file picker closed unexpectedly.".into(),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn analyze(&mut self, cx: &mut Context<Self>) {
        if self.busy || self.picker_open {
            return;
        }
        let paths: Vec<_> = self
            .queue
            .iter()
            .enumerate()
            .filter(|(_, row)| row.data.is_none())
            .map(|(i, row)| (i, row.path.clone()))
            .collect();
        if paths.is_empty() {
            return;
        }
        self.busy = true;
        self.done = 0;
        self.total = paths.len();
        self.notice = "Analyzing audio locally…".into();
        let worker = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            for (index, path) in paths {
                let result = worker
                    .spawn(async move {
                        batch::analyze_one(&path, true).map(|data| {
                            let peaks = peak_bins(&data);
                            (data, peaks)
                        })
                    })
                    .await;
                if this
                    .update(cx, |deck, cx| {
                        let row = &mut deck.queue[index];
                        match result {
                            Ok((data, peaks)) => {
                                row.data = Some(data);
                                row.peaks = peaks;
                                row.error = None;
                            }
                            Err(err) => row.error = Some(err),
                        }
                        deck.done += 1;
                        cx.notify();
                    })
                    .is_err()
                {
                    return;
                }
            }
            let _ = this.update(cx, |deck, cx| {
                let ready = deck.queue.iter().filter(|row| row.data.is_some()).count();
                let errors = deck.queue.iter().filter(|row| row.error.is_some()).count();
                deck.notice = format!("{ready} analyzed · {errors} failed");
                deck.busy = false;
                deck.total = 0;
                if std::mem::take(&mut deck.suggest_on_analyze) && deck.queue.len() == 1 {
                    deck.suggest(cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn suggest(&mut self, cx: &mut Context<Self>) {
        if self.suggestion_running || self.busy || self.picker_open {
            return;
        }
        let Some(index) = self.current else { return };
        let row = &mut self.queue[index];
        let Some(track) = &row.data else { return };
        if !row.suggestions.can_run() {
            return;
        }
        let path = row.path.clone();
        let duration = track.analysis.duration;
        self.show_suggestions = true;
        self.suggestion_running = true;
        row.suggestions = Lane::Running;
        self.notice = "Generating CUE-DETR proposals locally · hot cues untouched".into();
        let path_for_worker = path.clone();
        let task = cx.background_spawn(async move { suggestions::run(&path_for_worker, duration) });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |deck, cx| {
                deck.suggestion_running = false;
                if let Some(row) = deck.queue.get_mut(index) {
                    if row.suggestions.finish_for(&row.path, &path, result) {
                        deck.notice = if let Lane::Failed(_) = &row.suggestions {
                            format!(
                                "CUE-DETR unavailable for {} · hot cues unchanged",
                                title(&path)
                            )
                        } else {
                            format!(
                                "{} · {} local proposals · review before accepting",
                                title(&path),
                                row.suggestions.pending().len()
                            )
                        };
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn review_suggestion(
        &mut self,
        track_index: usize,
        seconds: f64,
        accept: bool,
        cx: &mut Context<Self>,
    ) {
        if self.current != Some(track_index) {
            return;
        }
        let Some(row) = self.queue.get_mut(track_index) else {
            return;
        };
        if accept {
            let Some(track) = row.data.as_mut() else {
                return;
            };
            self.notice = match row.suggestions.accept(track, seconds) {
                Ok(()) => format!("Accepted {} as a hot cue", timer(seconds)),
                Err(error) => error.into(),
            };
        } else if row.suggestions.dismiss(seconds) {
            self.notice = format!("Dismissed proposal at {}", timer(seconds));
        }
        cx.notify();
    }

    fn export(&mut self, cx: &mut Context<Self>) {
        if self.busy || self.picker_open {
            return;
        }
        let tracks = output_tracks(&self.queue);
        if tracks.is_empty() {
            return;
        }
        self.picker_open = true;
        let dir = std::env::current_dir().unwrap_or_default();
        let answer = cx.prompt_for_new_path(&dir, Some("cueit-engine-dj.xml"));
        let worker = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let result = match answer.await {
                Ok(Ok(Some(path))) => {
                    if !path
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("xml"))
                    {
                        Err("Choose a filename ending in .xml.".to_string())
                    } else {
                        worker
                            .spawn(async move {
                                exporters::export_engine_dj(&tracks, path)
                                    .map(Some)
                                    .map_err(|e| e.to_string())
                            })
                            .await
                    }
                }
                Ok(Ok(None)) => Ok(None),
                Ok(Err(err)) => Err(err.to_string()),
                Err(_) => Err("The save dialog closed unexpectedly.".into()),
            };
            let _ = this.update(cx, |deck, cx| {
                deck.picker_open = false;
                match result {
                    Ok(Some(path)) => {
                        deck.notice = format!("Exported {path} · Import via rekordbox in Engine DJ")
                    }
                    Ok(None) => (),
                    Err(err) => deck.notice = format!("Export failed: {err}"),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.current != Some(index) {
            self.player.seek(0.);
            self.playback_epoch = self.playback_epoch.wrapping_add(1);
            self.current = Some(index);
        }
        cx.notify();
    }

    fn data(&self) -> Option<&TrackData> {
        self.current
            .and_then(|i| self.queue.get(i))
            .and_then(|row| row.data.as_ref())
    }

    fn toggle(&mut self, cx: &mut Context<Self>) {
        if self.player.playing() {
            self.player.pause();
            self.playback_epoch = self.playback_epoch.wrapping_add(1);
            cx.notify();
            return;
        }
        if let Some((path, duration)) = self.data().map(|t| (t.path.clone(), t.analysis.duration)) {
            if self.player.position() >= duration {
                self.player.seek(0.);
            }
            self.start(path, duration, cx);
        }
    }

    fn start(&mut self, path: String, duration: f64, cx: &mut Context<Self>) {
        if let Err(err) = self.player.play(&path) {
            self.notice =
                format!("Playback could not start. Install ffplay and add it to PATH. {err}");
            cx.notify();
            return;
        }
        self.playback_epoch = self.playback_epoch.wrapping_add(1);
        let epoch = self.playback_epoch;
        let clock = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            loop {
                clock.timer(Duration::from_millis(45)).await;
                if !this.update(cx, |deck, cx| {
                    if deck.playback_epoch != epoch || !deck.player.playing() { return false; }
                    if deck.player.poll(duration) {
                        deck.notice = "Playback stopped: ffplay could not play this track or open the audio device.".into();
                    }
                    cx.notify();
                    deck.player.playing()
                }).unwrap_or(false) { break; }
            }
        }).detach();
        cx.notify();
    }

    fn seek(&mut self, seconds: f64, cx: &mut Context<Self>) {
        if let Some((path, duration)) = self.data().map(|t| (t.path.clone(), t.analysis.duration)) {
            let playing = self.player.playing();
            let seconds = seconds.clamp(0., duration);
            self.player.seek(seconds);
            self.playback_epoch = self.playback_epoch.wrapping_add(1);
            if playing && seconds < duration {
                self.start(path, duration, cx);
            }
            cx.notify();
        }
    }

    fn add_cue(&mut self, cx: &mut Context<Self>) {
        let time = self.player.position();
        if let Some(data) = self
            .current
            .and_then(|i| self.queue.get_mut(i))
            .and_then(|e| e.data.as_mut())
        {
            if data.cues.len() >= 8 {
                self.notice = "Engine DJ exports up to eight hot cues.".into();
            } else if time < data.analysis.duration {
                data.cues.push(Cue::new(
                    format!("Hot Cue {}", data.cues.len() + 1),
                    time,
                    "#F6AB74",
                ));
                data.cues.sort_by(|a, b| a.time.total_cmp(&b.time));
            }
        }
        cx.notify();
    }

    fn remove_cue(&mut self, cue: usize, cx: &mut Context<Self>) {
        if let Some(data) = self
            .current
            .and_then(|i| self.queue.get_mut(i))
            .and_then(|e| e.data.as_mut())
        {
            if cue < data.cues.len() {
                data.cues.remove(cue);
            }
        }
        cx.notify();
    }
}

fn label(value: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(11.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(DULL))
        .child(value.into())
}

fn mono(value: impl Into<SharedString>) -> Div {
    div()
        .font_family("monospace")
        .text_size(px(12.))
        .child(value.into())
}

fn panel() -> Div {
    div()
        .bg(rgb(PANEL))
        .border_1()
        .border_color(rgb(LINE))
        .rounded_xl()
}

impl Render for Deck {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let have_tracks = !self.queue.is_empty();
        let ready = self.queue.iter().filter(|row| row.data.is_some()).count();
        let blocked = self.busy || self.picker_open;
        let playing = self.player.playing();
        let current = self.current.and_then(|i| self.queue.get(i));
        let current_data = current.and_then(|row| row.data.as_ref());
        let duration = current_data.map_or(0., |t| t.analysis.duration);
        let cursor = self.player.position().min(duration);
        let track_title =
            current.map_or_else(|| "No track selected".into(), |entry| title(&entry.path));
        let peaks = current.map_or_else(Arc::default, |row| row.peaks.clone());
        let cues = current_data.map_or_else(Vec::new, |data| data.cues.clone());
        let proposals = current.map_or(&[][..], |row| row.suggestions.pending());
        let can_suggest = !blocked
            && !self.suggestion_running
            && current.is_some_and(|row| row.data.is_some() && row.suggestions.can_run());
        let metrics = current_data.map(|t| {
            (
                format!("{:.1}", t.analysis.bpm),
                format!("{} {}", t.analysis.key, t.analysis.scale),
                t.analysis.camelot.clone(),
            )
        });
        let (bpm, key, camelot) = metrics.unwrap_or_else(|| ("—".into(), "—".into(), "—".into()));
        let wave_bounds = self.grid_bounds.clone();
        let wave_content = canvas(move |bounds, _, _| wave_bounds.set(Some(bounds)), {
            let cues = cues.clone();
            let proposals = proposals.to_vec();
            move |bounds, _, window, _| {
                let w: f32 = bounds.size.width.into();
                let h: f32 = bounds.size.height.into();
                let draw = |win: &mut Window, x: f32, y: f32, width: f32, height: f32, color| {
                    let rect = Bounds::new(
                        bounds.origin + point(px(x), px(y)),
                        size(px(width), px(height)),
                    );
                    win.paint_quad(fill(rect, rgb(color)));
                };
                for i in 1..16 {
                    draw(
                        window,
                        w * (i as f32 / 16.),
                        0.,
                        1.,
                        h,
                        if i % 4 == 0 { 0x2a3943 } else { 0x1b262f },
                    );
                }
                for i in [0.25, 0.5, 0.75] {
                    draw(window, 0., h * i, w, 1., 0x25343e);
                }
                if peaks.is_empty() || duration <= 0. {
                    return;
                }
                let stride = w / peaks.len() as f32;
                let mid = h / 2.;
                let gain = 0.43 * h;
                for (i, (min, max)) in peaks.iter().enumerate() {
                    let x = stride * i as f32;
                    let top = mid - max.clamp(0., 1.) * gain;
                    let bottom = mid - min.clamp(-1., 0.) * gain;
                    let color = if x <= (cursor / duration) as f32 * w {
                        TEAL
                    } else {
                        0x3c9b96
                    };
                    draw(
                        window,
                        x,
                        top,
                        (stride - 0.6).max(0.65),
                        (bottom - top).max(1.0),
                        color,
                    );
                }
                for cue in &cues {
                    let x = ((cue.time / duration) as f32 * w).clamp(0., (w - 2.).max(0.));
                    draw(window, x, 0., 2., h, AMBER);
                    draw(window, x, 0., 8., 4., AMBER);
                }
                // Pending candidates only occupy the bottom rail; accepted hot
                // cue lines retain their own full-height layer.
                if !proposals.is_empty() {
                    draw(window, 0., h - 16., w, 16., 0x221f35);
                    for proposal in &proposals {
                        let x =
                            ((proposal.seconds / duration) as f32 * w).clamp(0., (w - 2.).max(0.));
                        draw(window, x, h - 16., 2., 16., VIOLET);
                        draw(window, x, h - 16., 7., 2., VIOLET);
                    }
                }
                let caret = ((cursor / duration) as f32 * w).clamp(0., (w - 2.).max(0.));
                draw(window, caret, 0., 2., h, 0xf2f9fb);
            }
        })
        .size_full();

        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .gap_4()
            .px_6()
            .py_4()
            .border_b_1()
            .border_color(rgb(LINE))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .size(px(44.))
                            .rounded_lg()
                            .bg(rgb(TEAL))
                            .text_color(rgb(BG))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(21.))
                            .font_weight(FontWeight::BOLD)
                            .child("C"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_size(px(21.))
                                    .font_weight(FontWeight::BOLD)
                                    .child("CueIt"),
                            )
                            .child(label("TRACK PREPARATION")),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new("files")
                            .outline()
                            .label("Add files")
                            .disabled(blocked)
                            .on_click(cx.listener(|deck, _, _, cx| deck.import(false, cx))),
                    )
                    .child(
                        Button::new("folder")
                            .outline()
                            .label("Add folders")
                            .disabled(blocked)
                            .on_click(cx.listener(|deck, _, _, cx| deck.import(true, cx))),
                    )
                    .child(
                        Button::new("analyze")
                            .primary()
                            .label(if self.total > 0 {
                                "Analyzing…"
                            } else {
                                "Analyze"
                            })
                            .disabled(blocked || self.queue.iter().all(|e| e.data.is_some()))
                            .on_click(cx.listener(|deck, _, _, cx| deck.analyze(cx))),
                    )
                    .child(
                        Button::new("export")
                            .outline()
                            .label("Export Engine DJ")
                            .disabled(blocked || ready == 0)
                            .on_click(cx.listener(|deck, _, _, cx| deck.export(cx))),
                    ),
            );

        let mut queue = div()
            .id("track-list")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll();
        for (i, entry) in self.queue.iter().enumerate() {
            let is_current = self.current == Some(i);
            let meta = if let Some(t) = &entry.data {
                format!("{:.1} BPM  /  {}", t.analysis.bpm, t.analysis.camelot)
            } else if entry.error.is_some() {
                "Analysis failed".into()
            } else {
                "Queued for analysis".into()
            };
            queue = queue.child(
                div()
                    .id(("queue-row", i))
                    .flex()
                    .items_center()
                    .min_h(px(63.))
                    .gap_3()
                    .px_4()
                    .py_2()
                    .border_b_1()
                    .border_color(rgb(LINE))
                    .bg(rgb(if is_current { 0x20343b } else { PANEL }))
                    .hover(|style| style.bg(rgb(0x24343f)))
                    .cursor_pointer()
                    .on_click(cx.listener(move |deck, _, _, cx| deck.select(i, cx)))
                    .child(
                        div()
                            .w(px(20.))
                            .text_color(rgb(if is_current { TEAL } else { DULL }))
                            .child(mono(format!("{:02}", i + 1))),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_ellipsis()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(title(&entry.path)),
                            )
                            .child(div().text_size(px(11.)).text_color(rgb(DULL)).child(meta)),
                    ),
            );
        }
        let queue_panel = panel()
            .w(px(270.))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .min_h_0()
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .px_4()
                    .py_3()
                    .border_b_1()
                    .border_color(rgb(LINE))
                    .child(label("TRACK QUEUE"))
                    .child(
                        div()
                            .text_color(rgb(TEAL))
                            .child(mono(format!("{ready}/{}", self.queue.len()))),
                    ),
            )
            .child(if have_tracks {
                queue.into_any_element()
            } else {
                div()
                    .px_5()
                    .py_6()
                    .text_sm()
                    .text_color(rgb(DULL))
                    .child("Add local tracks or a folder to start your set.")
                    .into_any_element()
            });

        let visual = div()
            .id("waveform")
            .relative()
            .h(px(if self.show_suggestions { 172. } else { 230. }))
            .flex_shrink_0()
            .bg(rgb(INSET))
            .rounded_lg()
            .border_1()
            .border_color(rgb(LINE))
            .overflow_hidden()
            .when(current_data.is_some(), |div| div.cursor_pointer())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |deck, e: &MouseDownEvent, _, cx| {
                    if let Some((bounds, duration)) = deck
                        .grid_bounds
                        .get()
                        .zip(deck.data().map(|track| track.analysis.duration))
                    {
                        let offset: f32 = (e.position.x - bounds.origin.x).into();
                        let width: f32 = bounds.size.width.into();
                        if width > 0. {
                            deck.seek((offset / width).clamp(0., 1.) as f64 * duration, cx);
                        }
                    }
                }),
            )
            .child(wave_content)
            .when(current_data.is_none(), |view| {
                view.child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .rounded_md()
                                .bg(rgb(INSET))
                                .border_1()
                                .border_color(rgb(LINE))
                                .px_4()
                                .py_3()
                                .text_sm()
                                .text_color(rgb(DULL))
                                .child(if !have_tracks {
                                    "Add a track to open the deck"
                                } else {
                                    "Analyze this track to see its waveform"
                                }),
                        ),
                )
            });

        let stats = [("TEMPO", bpm), ("TONALITY", key), ("CAMELOT", camelot)]
            .into_iter()
            .map(|(name, value)| {
                div()
                    .min_w(px(86.))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .px_3()
                    .py_2()
                    .bg(rgb(INSET))
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(LINE))
                    .child(label(name))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(TEAL))
                            .child(value),
                    )
            });
        let top_deck = panel()
            .p_5()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_4()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(label("ACTIVE DECK"))
                            .child(
                                div()
                                    .text_ellipsis()
                                    .text_size(px(25.))
                                    .font_weight(FontWeight::BOLD)
                                    .child(track_title),
                            ),
                    )
                    .child(div().flex().items_center().gap_2().children(stats)),
            )
            .child(visual)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                Button::new("start")
                                    .outline()
                                    .label("Start")
                                    .disabled(current_data.is_none())
                                    .on_click(cx.listener(|deck, _, _, cx| deck.seek(0., cx))),
                            )
                            .child(
                                Button::new("play")
                                    .primary()
                                    .label(if playing { "Pause" } else { "Play" })
                                    .disabled(current_data.is_none())
                                    .on_click(cx.listener(|deck, _, _, cx| deck.toggle(cx))),
                            ),
                    )
                    .child(div().text_color(rgb(DULL)).child(mono(format!(
                        "{} / {}",
                        timer(cursor),
                        timer(duration)
                    )))),
            );

        let mut cue_panel = panel().flex().flex_col().gap_2().p_4().child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(label("HOT CUES"))
                        .child(
                            div()
                                .text_color(rgb(AMBER))
                                .child(mono(format!("{}/8", cues.len()))),
                        ),
                )
                .child(
                    Button::new("add-cue")
                        .outline()
                        .label("Add cue at playhead")
                        .disabled(current_data.is_none() || cues.len() >= 8 || cursor >= duration)
                        .on_click(cx.listener(|deck, _, _, cx| deck.add_cue(cx))),
                ),
        );
        if cues.is_empty() {
            let error = current.and_then(|row| row.error.as_deref());
            cue_panel = cue_panel.child(
                div().py_2().text_sm().text_color(rgb(DULL)).child(
                    error
                        .unwrap_or(if current_data.is_some() {
                            "No cues yet. Pick a point in the waveform and add one."
                        } else {
                            "Cue suggestions will appear once analysis finishes."
                        })
                        .to_owned(),
                ),
            );
        }
        for (i, cue) in cues.into_iter().enumerate() {
            let seconds = cue.time;
            cue_panel = cue_panel.child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_3()
                    .py_1()
                    .bg(rgb(INSET))
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(LINE))
                    .child(
                        div()
                            .w(px(30.))
                            .text_color(rgb(AMBER))
                            .child(mono(format!("{:02}", i + 1))),
                    )
                    .child(div().flex_1().min_w_0().text_ellipsis().child(cue.name))
                    .child(div().text_color(rgb(DULL)).child(mono(timer(seconds))))
                    .child(
                        Button::new(("jump-cue", i))
                            .outline()
                            .label("Jump")
                            .on_click(cx.listener(move |deck, _, _, cx| deck.seek(seconds, cx))),
                    )
                    .child(
                        Button::new(("remove-cue", i))
                            .outline()
                            .label("Remove")
                            .on_click(cx.listener(move |deck, _, _, cx| deck.remove_cue(i, cx))),
                    ),
            );
        }

        let mut proposal_panel = panel()
            .p_4()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(label("CUE-DETR PROPOSALS"))
                            .child(
                                div()
                                    .text_color(rgb(VIOLET))
                                    .child(mono(format!("{:02}", proposals.len()))),
                            ),
                    )
                    .child(
                        Button::new("run-detr")
                            .outline()
                            .label("Generate locally")
                            .disabled(!can_suggest)
                            .on_click(cx.listener(|deck, _, _, cx| deck.suggest(cx))),
                    ),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(DULL))
                    .child("Purple markers are proposals. Only accepted cues are exported."),
            );
        match current.map(|row| &row.suggestions) {
            Some(Lane::Running) => {
                proposal_panel = proposal_panel.child(label("Analyzing this track locally…"));
            }
            Some(Lane::Failed(error)) => {
                proposal_panel = proposal_panel.child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(AMBER))
                        .child(error.clone()),
                );
            }
            Some(Lane::Ready(rows)) if rows.is_empty() => {
                proposal_panel =
                    proposal_panel.child(label("No pending proposals for this track."));
            }
            _ if current_data.is_none() => {
                proposal_panel =
                    proposal_panel.child(label("Analyze a track before generating proposals."));
            }
            _ => (),
        }
        if let Some((track_index, data)) = self.current.zip(current_data) {
            for (i, proposal) in proposals.iter().enumerate() {
                let seconds = proposal.seconds;
                let accept = suggestions::check_accept(data, seconds);
                let detail = accept.err().unwrap_or("Unlabeled proposal");
                proposal_panel = proposal_panel.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .bg(rgb(INSET))
                        .rounded_md()
                        .border_1()
                        .border_color(rgb(LINE))
                        .px_3()
                        .py_1()
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_w_0()
                                .child(div().text_color(rgb(VIOLET)).child(mono(timer(seconds))))
                                .child(
                                    div()
                                        .text_size(px(10.))
                                        .text_ellipsis()
                                        .text_color(rgb(DULL))
                                        .child(detail),
                                ),
                        )
                        .child(
                            div()
                                .text_color(rgb(DULL))
                                .child(mono(format!("Rel. {:.2}", proposal.score))),
                        )
                        .child(
                            Button::new(("jump-proposal", i))
                                .outline()
                                .label("Jump")
                                .on_click(cx.listener(move |deck, _, _, cx| {
                                    if deck.current == Some(track_index) {
                                        deck.seek(seconds, cx);
                                    }
                                })),
                        )
                        .child(
                            Button::new(("accept-proposal", i))
                                .primary()
                                .label("Accept")
                                .disabled(accept.is_err())
                                .on_click(cx.listener(move |deck, _, _, cx| {
                                    deck.review_suggestion(track_index, seconds, true, cx)
                                })),
                        )
                        .child(
                            Button::new(("dismiss-proposal", i))
                                .outline()
                                .label("Dismiss")
                                .on_click(cx.listener(move |deck, _, _, cx| {
                                    deck.review_suggestion(track_index, seconds, false, cx)
                                })),
                        ),
                );
            }
        }
        let inspector = div()
            .flex()
            .flex_col()
            .gap_2()
            .flex_shrink_0()
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        Button::new("hot-cues-panel")
                            .outline()
                            .selected(!self.show_suggestions)
                            .label("Hot cues")
                            .on_click(cx.listener(|deck, _, _, cx| {
                                deck.show_suggestions = false;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("cue-detr-panel")
                            .outline()
                            .selected(self.show_suggestions)
                            .label("CUE-DETR")
                            .on_click(cx.listener(|deck, _, _, cx| {
                                deck.show_suggestions = true;
                                cx.notify();
                            })),
                    ),
            )
            .child(if self.show_suggestions {
                proposal_panel.into_any_element()
            } else {
                cue_panel.into_any_element()
            });

        let notice = if self.notice.is_empty() {
            "Ready · No audio uploaded".to_owned()
        } else {
            self.notice.clone()
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(BG))
            .text_color(rgb(INK))
            .text_sm()
            .child(header)
            .child(
                div()
                    .flex()
                    .min_h_0()
                    .flex_1()
                    .gap_4()
                    .p_4()
                    .child(queue_panel)
                    .child(
                        div()
                            .id("deck-scroll")
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .overflow_y_scroll()
                            .gap_4()
                            .child(top_deck)
                            .child(inspector),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .px_5()
                    .py_2()
                    .border_t_1()
                    .border_color(rgb(LINE))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_ellipsis()
                            .text_color(rgb(DULL))
                            .child(notice),
                    )
                    .child(div().flex_shrink_0().text_color(rgb(TEAL)).child(mono(
                        if self.total > 0 {
                            format!("ANALYZING  {}/{}", self.done, self.total)
                        } else {
                            "LOCAL WORKSPACE".to_owned()
                        },
                    ))),
            )
    }
}

fn main() {
    let mut tracks = Vec::new();
    let mut analyze_on_import = false;
    let mut positional = false;
    let mut suggest_on_open = false;
    for arg in std::env::args().skip(1) {
        if !positional && arg == "--" {
            positional = true;
        } else if !positional && arg == "--analyze-on-open" {
            analyze_on_import = true;
        } else if !positional && arg == "--suggest-on-open" {
            suggest_on_open = true;
        } else {
            tracks.push(arg);
        }
    }
    gpui_kit::application().run(move |cx| {
        gpui_kit::init(cx);
        Theme::change(ThemeMode::Dark, None, cx);
        let theme = Theme::global_mut(cx);
        theme.colors.primary = rgb(TEAL).into();
        theme.colors.primary_foreground = rgb(BG).into();
        theme.colors.button_primary_foreground = rgb(BG).into();
        theme.tokens.button_primary = Hsla::from(rgb(TEAL)).into();
        theme.tokens.button_primary_hover = Hsla::from(rgb(0x91f1e4)).into();
        theme.tokens.button_primary_active = Hsla::from(rgb(0x45b7a9)).into();
        let bounds = Bounds::centered(None, size(px(1100.), px(770.)), cx);
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(840.), px(555.))),
                titlebar: Some(TitlebarOptions {
                    title: Some("CueIt · Track Preparation".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            cx,
            move |_, cx| {
                cx.new(move |cx| {
                    let mut deck = Deck {
                        analyze_on_import: analyze_on_import && !tracks.is_empty(),
                        suggest_on_analyze: suggest_on_open
                            && analyze_on_import
                            && tracks.len() == 1,
                        show_suggestions: suggest_on_open && analyze_on_import && tracks.len() == 1,
                        ..Default::default()
                    };
                    if !tracks.is_empty() {
                        deck.add_paths(tracks, cx);
                    }
                    deck
                })
            },
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}

#[cfg(test)]
mod tests {
    use super::{TrackData, peak_bins, timer};
    use cueit_core::types::AnalysisResult;

    #[test]
    fn waveform_bins_preserve_narrow_transients() {
        let mut analysis = AnalysisResult {
            peak_mins: vec![0.; 960],
            peak_maxs: vec![0.; 960],
            ..Default::default()
        };
        analysis.peak_mins[29] = -0.75;
        analysis.peak_maxs[880] = 0.9;
        let t = TrackData {
            analysis,
            path: "dummy.wav".into(),
            cues: vec![],
        };
        let bins = peak_bins(&t);
        assert_eq!(bins.len(), 480);
        assert_eq!(bins[14], (-0.75, 0.));
        assert_eq!(bins[440], (0., 0.9));
    }

    #[test]
    fn renders_readable_transport_time() {
        assert_eq!(timer(70.5), "01:10.500");
        assert_eq!(timer(-2.), "00:00.000");
    }
    #[test]
    fn only_accepted_proposals_ever_reach_engine_xml() {
        use super::{Cue, Entry, Lane, exporters, output_tracks};
        use crate::suggestions::Suggestion;
        let dir = tempfile::tempdir().unwrap();
        let audio = dir.path().join("test.wav");
        std::fs::write(&audio, b"fixture file").unwrap();
        let original = Cue::new("Manual cue", 12.0, "#FF0000");
        let mut queue = [Entry {
            path: audio.to_string_lossy().into(),
            data: Some(TrackData {
                path: audio.to_string_lossy().into(),
                analysis: AnalysisResult {
                    duration: 30.,
                    ..Default::default()
                },
                cues: vec![original.clone()],
            }),
            peaks: Default::default(),
            error: None,
            suggestions: Lane::Ready(vec![
                Suggestion {
                    seconds: 2.,
                    score: 0.96,
                },
                Suggestion {
                    seconds: 5.,
                    score: 0.99,
                },
            ]),
        }];
        let output = dir.path().join("out.xml");
        exporters::export_engine_dj(&output_tracks(&queue), &output).unwrap();
        let before = std::fs::read_to_string(&output).unwrap();
        assert!(before.contains("Manual cue"));
        assert!(!before.contains("CUE-DETR cue"));
        assert!(queue[0].suggestions.dismiss(5.));
        let row = &mut queue[0];
        row.suggestions
            .accept(row.data.as_mut().unwrap(), 2.)
            .unwrap();
        assert_eq!(row.data.as_ref().unwrap().cues[0], original);
        exporters::export_engine_dj(&output_tracks(&queue), &output).unwrap();
        let after = std::fs::read_to_string(&output).unwrap();
        assert!(after.contains("Name=\"CUE-DETR cue\" Type=\"0\" Start=\"2.000\" Num=\"1\""));
        assert!(!after.contains("Start=\"5.000\""));
    }
}

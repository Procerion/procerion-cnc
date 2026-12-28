#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use eframe::egui;
use procerion_cnc::{
    i18n::{self, tr},
    pendant::{Display, Event, Key, Pendant, Selector},
    simulation::{loopback_address, Job, NetworkClient, Position, RunState, Telemetry, MAX_JOB_BYTES},
    theme,
    visu::{Definition, Snapshot, WatchBindings},
};
use plc_studio::profiles;
use std::{
    collections::VecDeque,
    io::Read,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::mpsc,
    time::{Duration, Instant},
};

fn open_screen(path: &Path) -> Result<Definition, String> {
    const LIMIT: u64 = 16 * 1024;
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .map_err(|error| error.to_string())?
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() as u64 > LIMIT {
        return Err(tr("Screen definition exceeds 16 KiB.").into());
    }
    let screen: Definition = serde_json::from_slice(&bytes).map_err(|error| error.to_string())?;
    screen.validate()?;
    Ok(screen)
}

fn open_job(path: &Path) -> Result<Job, String> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(MAX_JOB_BYTES as u64 + 1).read_to_end(&mut bytes))
        .map_err(|error| error.to_string())?;
    Job::decode(&bytes)
}

/// The reading thread of the live view: a stop signal one way, samples the other.
type LiveWorker = (mpsc::Sender<()>, mpsc::Receiver<Result<LiveSample, String>>);
enum SimAction {
    Stage(Job),
    Start(String),
    Pause(String),
    Resume(String),
    Reset(String),
    Status(String),
    /// A request on the engine that answers with where the machine stands (jog, override).
    Engine(&'static str, serde_json::Value),
}

type SimReply = Result<(Option<Job>, Instant, Telemetry), String>;

enum SimEvent {
    Command(SimReply),
    Status(SimReply),
    /// Where the machine stands (a poll, or the answer to a jog); an error is the engine's
    /// refusal, not a lost connection.
    Position(Result<(Instant, Position), String>),
}

struct SimWorker {
    requests: mpsc::Sender<SimAction>,
    replies: mpsc::Receiver<SimEvent>,
}

enum SimConnection {
    Child(Box<plc_runtime_client::RpcClient>),
    Network(NetworkClient),
}

impl SimConnection {
    fn connect(endpoint: Option<SocketAddr>) -> Result<Self, String> {
        match endpoint {
            Some(address) => NetworkClient::connect(address).map(Self::Network),
            None => {
                let path = std::env::current_exe().map_err(|error| error.to_string())?;
                plc_runtime_client::RpcClient::spawn_with_args(&path, &["--cnc-sim-runtime"])
                    .map(|client| Self::Child(Box::new(client)))
                    .map_err(String::from)
            }
        }
    }

    fn call(
        &mut self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        match self {
            Self::Child(client) => client.call(method, params).map_err(String::from),
            Self::Network(client) => client.call(method, params),
        }
    }
}

impl SimWorker {
    fn spawn(endpoint: Option<SocketAddr>) -> Self {
        let (requests, actions) = mpsc::channel();
        let (results, replies) = mpsc::sync_channel(4);
        std::thread::spawn(move || {
            let mut client = SimConnection::connect(endpoint);
            let mut revision: Option<String> = None;
            // An engine before v0.3.0 has no cnc.position: then it is not asked again.
            let mut positions = true;
            loop {
                match actions.recv_timeout(Duration::from_millis(80)) {
                    Ok(SimAction::Engine(method, params)) => {
                        let result = match &mut client {
                            Ok(client) => Self::position(client, method, params),
                            Err(error) => Err(error.clone()),
                        };
                        if results.send(SimEvent::Position(result)).is_err() {
                            break;
                        }
                    }
                    Ok(action) => {
                        let result = match &mut client {
                            Ok(client) => Self::call(client, action),
                            Err(error) => Err(error.clone()),
                        };
                        if let Ok((_, _, status)) = &result {
                            revision = Some(status.revision.clone());
                        }
                        if results.send(SimEvent::Command(result)).is_err() {
                            break;
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        if let (true, Ok(client)) = (positions, &mut client) {
                            let result = Self::position(client, "cnc.position", serde_json::json!({}));
                            positions = result.is_ok();
                            if result.is_ok()
                                && matches!(
                                    results.try_send(SimEvent::Position(result)),
                                    Err(mpsc::TrySendError::Disconnected(_))
                                )
                            {
                                break;
                            }
                        }
                        if let Err(error) = &client {
                            if revision.is_none() {
                                let _ = results.send(SimEvent::Status(Err(error.clone())));
                                break;
                            }
                        }
                        let (Some(active), Ok(client)) = (&revision, &mut client) else {
                            continue;
                        };
                        let result = Self::call(client, SimAction::Status(active.clone()));
                        let failed = result.is_err();
                        if failed {
                            // Deliver the terminal error even when the UI is briefly busy.
                            let _ = results.send(SimEvent::Status(result));
                            break;
                        }
                        if matches!(
                            results.try_send(SimEvent::Status(result)),
                            Err(mpsc::TrySendError::Disconnected(_))
                        ) {
                            break;
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        });
        Self { requests, replies }
    }

    fn position(client: &mut SimConnection, method: &str, params: serde_json::Value) -> Result<(Instant, Position), String> {
        let received = client.call(method, params)?;
        let position: Position = serde_json::from_value(received).map_err(|error| error.to_string())?;
        Ok((Instant::now(), position))
    }

    fn call(client: &mut SimConnection, action: SimAction) -> SimReply {
        let (method, params, job, revision) = match action {
            SimAction::Stage(job) => {
                let params = serde_json::to_value(&job).map_err(|error| error.to_string())?;
                let revision = job.revision.clone();
                ("cnc.stage", params, Some(job), revision)
            }
            action => {
                let (method, revision) = match action {
                    SimAction::Start(revision) => ("cnc.start", revision),
                    SimAction::Pause(revision) => ("cnc.pause", revision),
                    SimAction::Resume(revision) => ("cnc.resume", revision),
                    SimAction::Reset(revision) => ("cnc.reset", revision),
                    SimAction::Status(revision) => ("cnc.status", revision),
                    SimAction::Stage(_) | SimAction::Engine(..) => unreachable!(),
                };
                (
                    method,
                    serde_json::json!({"revision": revision}),
                    None,
                    revision,
                )
            }
        };
        let received = client.call(method, params)?;
        let telemetry: Telemetry =
            serde_json::from_value(received).map_err(|error| error.to_string())?;
        if telemetry.revision != revision {
            return Err(tr("Runtime returned a different CNC revision.").into());
        }
        Ok((job, Instant::now(), telemetry))
    }
}

#[derive(Default)]
struct Simulation {
    job: Option<Job>,
    network_address: String,
    path_view: PathView,
    telemetry: Option<(Instant, Telemetry)>,
    worker: Option<SimWorker>,
    pending_stage: Option<bool>,
    error: Option<String>,
    /// Where the machine stands, from the engine (v0.3.0), also without a job.
    position: Option<(Instant, Position)>,
    /// The engine's last refusal of a jog or an override.
    refusal: Option<String>,
}

impl Simulation {
    fn running(&self) -> bool {
        self.telemetry
            .as_ref()
            .is_some_and(|(_, status)| matches!(status.state, RunState::Running | RunState::Holding | RunState::Paused))
    }

    fn visible(&self) -> bool {
        self.worker.is_some() || self.job.is_some() || self.error.is_some()
    }

    fn endpoint(&mut self) -> Result<Option<SocketAddr>, ()> {
        if self.network_address.trim().is_empty() {
            return Ok(None);
        }
        loopback_address(self.network_address.trim()).map(Some).map_err(|error| self.error = Some(error))
    }

    /// A jog or an override: not held back by a job being staged.
    fn send_engine(&mut self, method: &'static str, params: serde_json::Value) {
        let Ok(endpoint) = self.endpoint() else { return };
        let worker = self.worker.get_or_insert_with(|| SimWorker::spawn(endpoint));
        if worker.requests.send(SimAction::Engine(method, params)).is_err() {
            self.worker = None;
            self.error = Some(tr("CNC simulator process is unavailable.").into());
        }
    }

    /// Where the machine stands now, from the latest of the engine's answers.
    fn machine_position(&self) -> Option<[f64; 3]> {
        let fresh = |received: &Instant| received.elapsed() < Duration::from_secs(2);
        let position = self.position.as_ref().filter(|(at, _)| fresh(at));
        let telemetry = self.telemetry.as_ref().filter(|(at, _)| fresh(at));
        match (position, telemetry) {
            (Some((a, p)), Some((b, t))) => Some(if a >= b { p.position } else { t.position }),
            (Some((_, p)), None) => Some(p.position),
            (None, Some((_, t))) => Some(t.position),
            (None, None) => None,
        }
    }

    fn send(&mut self, action: SimAction) {
        if self.pending_stage.is_some() {
            return;
        }
        let staging = matches!(action, SimAction::Stage(_));
        let Ok(endpoint) = self.endpoint() else { return };
        let worker = self
            .worker
            .get_or_insert_with(|| SimWorker::spawn(endpoint));
        if worker.requests.send(action).is_ok() {
            self.pending_stage = Some(staging);
            self.error = None;
        } else {
            self.worker = None;
            self.telemetry = None;
            self.error = Some(tr("CNC simulator process is unavailable.").into());
        }
    }

    fn stage(&mut self, path: &Path) {
        match open_job(path) {
            Ok(job) => self.send(SimAction::Stage(job)),
            Err(error) => self.error = Some(error),
        }
    }

    fn apply_event(&mut self, event: SimEvent) {
        match event {
            SimEvent::Command(Ok((job, received, telemetry))) => {
                if let Some(job) = job {
                    if self
                        .job
                        .as_ref()
                        .is_none_or(|current| current.revision != job.revision)
                    {
                        self.path_view.fit();
                    }
                    self.job = Some(job);
                }
                self.telemetry = Some((received, telemetry));
                self.pending_stage = None;
            }
            SimEvent::Command(Err(error)) => {
                if self.pending_stage.take() != Some(true) || self.job.is_none() {
                    self.telemetry = None;
                    self.worker = None;
                }
                self.error = Some(error);
            }
            SimEvent::Status(Ok((_, received, telemetry))) => {
                if self
                    .job
                    .as_ref()
                    .is_some_and(|job| job.revision == telemetry.revision)
                {
                    self.telemetry = Some((received, telemetry));
                }
            }
            SimEvent::Status(Err(error)) => {
                self.worker = None;
                self.pending_stage = None;
                self.telemetry = None;
                self.position = None;
                self.error = Some(error);
            }
            SimEvent::Position(Ok(position)) => {
                self.refusal = None;
                self.position = Some(position);
            }
            SimEvent::Position(Err(error)) => self.refusal = Some(error),
        }
    }

    fn update(&mut self, ctx: &egui::Context) {
        while let Some(worker) = &self.worker {
            match worker.replies.try_recv() {
                Ok(event) => self.apply_event(event),
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.worker = None;
                    self.pending_stage = None;
                    self.telemetry = None;
                    self.position = None;
                    self.error = Some(tr("CNC simulator process disconnected.").into());
                }
                Err(mpsc::TryRecvError::Empty) => break,
            }
        }
        if self.worker.is_some() {
            ctx.request_repaint_after(Duration::from_millis(40));
        }
    }

    fn show(&mut self, ui: &mut egui::Ui) {
        if let Some(error) = &self.error {
            procerion_ui::message(ui, theme::error(), tr(error), None);
        }
        if let Some(refusal) = &self.refusal {
            procerion_ui::message(ui, theme::warning(), tr(refusal), None);
        }
        let Some(job) = &self.job else {
            if self.pending_stage.is_some() {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(tr("Checking the job in the CNC runtime…"));
                });
            }
            if let Some((_, now)) = self.position.as_ref().filter(|(at, _)| at.elapsed() < Duration::from_secs(2)) {
                procerion_ui::card(ui, tr("Machine"), |ui| {
                    let (state, color) = if now.jogging {
                        (tr("Jogging"), theme::success())
                    } else {
                        (tr("No job · jog with the pendant"), theme::muted())
                    };
                    state_line(ui, state, color);
                    if let Some(reason) = &now.reason {
                        ui.colored_label(theme::warning(), tr(reason));
                    }
                    ui.label(i18n::format(
                        "Speed {} mm/min · Feed override {} % (panel {} %)",
                        &[
                            &format!("{:.0}", now.speed_mm_min),
                            &format!("{:.0}", now.override_percent),
                            &format!("{:.0}", now.panel_override_percent),
                        ],
                    ));
                });
                show_cards(ui, &axis_cards(Some(now.position)));
            }
            return;
        };
        let fresh = self
            .telemetry
            .as_ref()
            .filter(|(received, status)| {
                received.elapsed() < Duration::from_secs(2) && status.revision == job.revision
            })
            .map(|(_, status)| status);
        let state = fresh.map(|status| status.state);
        let mut action = None;
        procerion_ui::card(ui, "", |ui| {
            let (text, color) = match state {
                Some(RunState::Staged) => (tr("Ready to start"), theme::muted()),
                Some(RunState::Running) if fresh.is_some_and(|status| status.dwell) => (tr("Dwell"), theme::success()),
                Some(RunState::Running) => (tr("Running"), theme::success()),
                Some(RunState::Holding) => (tr("Stopping"), theme::warning()),
                Some(RunState::Paused) => (tr("Paused"), theme::warning()),
                Some(RunState::Complete) => (tr("Complete"), theme::success()),
                None => (tr("Waiting for fresh runtime data"), theme::warning()),
            };
            state_line(ui, text, color);
            if let Some(reason) = fresh.and_then(|status| status.reason.as_ref()) {
                ui.colored_label(theme::warning(), tr(reason));
            }
            if let Some(status) = fresh {
                ui.label(i18n::format(
                    "Speed {} mm/min · Feed override {} %",
                    &[&format!("{:.0}", status.speed_mm_min), &format!("{:.0}", status.override_percent)],
                ));
            }
            if let Some(progress) = fresh.and_then(|status| status.progress.as_ref()).filter(|p| p.total_seconds > 0.) {
                let fraction = (progress.elapsed_seconds / progress.total_seconds).clamp(0., 1.);
                let text = i18n::format(
                    "Program time · {} / {} s",
                    &[&format!("{:.1}", progress.elapsed_seconds), &format!("{:.1}", progress.total_seconds)],
                );
                let bar = egui::ProgressBar::new(fraction as f32).fill(theme::accent().gamma_multiply(0.55));
                ui.add(bar.text(text));
            }
            ui.add_space(4.);
            let idle = self.pending_stage.is_none();
            ui.horizontal_wrapped(|ui| {
                let startable = matches!(state, Some(RunState::Staged | RunState::Complete));
                let running = matches!(state, Some(RunState::Running | RunState::Holding | RunState::Paused));
                if !running {
                    if touch(ui, startable && idle, tr("Run simulation"), true) {
                        action = Some(SimAction::Start(job.revision.clone()));
                    }
                } else if state == Some(RunState::Paused) {
                    if touch(ui, idle, tr("Resume"), true) {
                        action = Some(SimAction::Resume(job.revision.clone()));
                    }
                } else if touch(ui, idle, tr("Pause"), true) {
                    action = Some(SimAction::Pause(job.revision.clone()));
                }
                let used = state.is_some_and(|state| state != RunState::Staged);
                if touch(ui, used && idle, tr("Reset simulation"), false) {
                    action = Some(SimAction::Reset(job.revision.clone()));
                }
            });
            ui.horizontal_wrapped(|ui| {
                procerion_ui::note(ui, tr("Program revision"));
                ui.add(egui::Label::new(egui::RichText::new(&job.revision).monospace().small().color(theme::muted())).truncate());
            });
        });
        show_cards(ui, &axis_cards(self.machine_position()));
        let active_line = fresh.and_then(|status| status.line);
        let last_line = (state == Some(RunState::Complete))
            .then(|| job.moves.last().map(|step| step.line))
            .flatten();
        let view = &mut self.path_view;
        procerion_ui::card(ui, tr("Toolpath"), |ui| show_simulation_path(ui, job, fresh, view));
        procerion_ui::card(ui, tr("Program"), |ui| {
            show_simulation_program(ui, &job.source, active_line, last_line);
        });
        if let Some(action) = action {
            self.send(action);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Projection {
    Xy,
    Xz,
    Yz,
}

impl Projection {
    const ALL: [Self; 3] = [Self::Xy, Self::Xz, Self::Yz];

    fn axes(self) -> [usize; 2] {
        match self {
            Self::Xy => [0, 1],
            Self::Xz => [0, 2],
            Self::Yz => [1, 2],
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Xy => "XY",
            Self::Xz => "XZ",
            Self::Yz => "YZ",
        }
    }
}

fn show_simulation_program(
    ui: &mut egui::Ui,
    source: &str,
    active_line: Option<usize>,
    last_line: Option<usize>,
) {
    const ROWS: usize = 5;
    let start = active_line.or(last_line).unwrap_or(1).saturating_sub(3);
    egui::Frame::new().fill(theme::editor()).corner_radius(4).inner_margin(8).show(ui, |ui| {
        ui.set_width(ui.available_width());
        let row_height = ui.text_style_height(&egui::TextStyle::Monospace);
        ui.set_min_height(
            ROWS as f32 * row_height + (ROWS - 1) as f32 * ui.spacing().item_spacing.y,
        );
        for (index, source_line) in source.lines().enumerate().skip(start).take(ROWS) {
            let number = index + 1;
            let active = active_line == Some(number);
            let marker = if active { "▶" } else { " " };
            let line = format!("{marker} {number:>5}  {source_line}");
            let mut text = egui::RichText::new(&line).monospace();
            if active {
                let highlight = ui.visuals().selection;
                text = text
                    .color(highlight.stroke.color)
                    .background_color(highlight.bg_fill);
            }
            let response = ui.add(egui::Label::new(text).truncate());
            response.on_hover_text(if active {
                format!("{}\n{source_line}", i18n::format("Active line {}", &[&number.to_string()]))
            } else {
                line
            });
        }
    });
}

#[derive(Default)]
struct PathView {
    projection: Option<Projection>,
    zoom_step: i32,
    pan: egui::Vec2,
}

impl PathView {
    fn fit(&mut self) {
        self.zoom_step = 0;
        self.pan = egui::Vec2::ZERO;
    }
}

fn show_simulation_path(
    ui: &mut egui::Ui,
    job: &Job,
    status: Option<&Telemetry>,
    view: &mut PathView,
) {
    let extents = job
        .moves
        .iter()
        .fold([[0.0_f64; 2]; 3], |mut bounds, step| {
            for (range, value) in bounds.iter_mut().zip(step.to) {
                range[0] = range[0].min(value);
                range[1] = range[1].max(value);
            }
            bounds
        });
    let spans = extents.map(|[low, high]| high - low);
    let area = |projection: Projection| {
        let [u, v] = projection.axes();
        spans[u].max(1.) * spans[v].max(1.)
    };
    let automatic = Projection::ALL
        .into_iter()
        .reduce(|best, candidate| {
            if area(candidate) > area(best) {
                candidate
            } else {
                best
            }
        })
        .unwrap();
    let travelled_color = theme::success();
    ui.horizontal_wrapped(|ui| {
        procerion_ui::note(ui, tr("— Planned"));
        if status
            .is_some_and(|status| status.progress.is_some() || status.state == RunState::Complete)
        {
            ui.colored_label(travelled_color, tr("━ Travelled"));
        }
        let previous_projection = view.projection;
        egui::ComboBox::from_id_salt("simulation-projection")
            .selected_text(view.projection.map_or_else(
                || i18n::format("Auto ({})", &[automatic.label()]),
                |value| value.label().into(),
            ))
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut view.projection, None, tr("Auto"));
                for value in Projection::ALL {
                    ui.selectable_value(&mut view.projection, Some(value), value.label());
                }
            });
        if previous_projection != view.projection {
            view.fit();
        }
        if ui
            .add_enabled(view.zoom_step > 0, egui::Button::new(tr("Zoom out")))
            .clicked()
        {
            view.zoom_step -= 1;
        }
        if ui
            .add_enabled(view.zoom_step < 8, egui::Button::new(tr("Zoom in")))
            .clicked()
        {
            view.zoom_step += 1;
        }
        if ui.button(tr("Fit view")).clicked() {
            view.fit();
        }
    });
    let [u, v] = view.projection.unwrap_or(automatic).axes();
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 260.), egui::Sense::drag());
    let response = response.on_hover_cursor(egui::CursorIcon::Grab);
    if response.dragged() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        view.pan += response.drag_delta();
    }
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 4., theme::editor());
    let bounds = [extents[u], extents[v]];
    let plot = rect.shrink(16.0_f32.min(rect.width() / 4.));
    let span = bounds.map(|[low, high]| (high - low).max(1.));
    let center = bounds.map(|[low, high]| low + (high - low) * 0.5);
    let scale = (f64::from(plot.width()) / span[0]).min(f64::from(plot.height()) / span[1])
        * 1.5_f64.powi(view.zoom_step);
    let origin = plot.center() + view.pan;
    let project = |point: [f64; 3]| {
        egui::pos2(
            origin.x + ((point[u] - center[0]) * scale) as f32,
            origin.y - ((point[v] - center[1]) * scale) as f32,
        )
    };
    let points = std::iter::once([0.; 3])
        .chain(job.moves.iter().map(|step| step.to))
        .map(project)
        .collect();
    painter.add(egui::Shape::line(
        points,
        egui::Stroke::new(1.5_f32, theme::muted()),
    ));
    if let Some(status) = status {
        let completed = status.state == RunState::Complete;
        if completed || status.progress.is_some() {
            let mut remaining = status
                .progress
                .as_ref()
                .map_or(0., |progress| progress.elapsed_seconds);
            let mut travelled = vec![project([0.; 3])];
            for (index, step) in job.moves.iter().enumerate() {
                // The engine says which move it is on; its plan time is not the moves' seconds.
                let done = match status.step {
                    Some(current) => index < current,
                    None => completed || remaining >= step.seconds,
                };
                if !done {
                    break;
                }
                travelled.push(project(step.to));
                remaining -= step.seconds;
            }
            let current = project(status.position);
            if travelled.last() != Some(&current) {
                travelled.push(current);
            }
            if travelled.len() >= 2 {
                painter.add(egui::Shape::line(
                    travelled,
                    egui::Stroke::new(2.5_f32, travelled_color),
                ));
            }
        }
        painter.circle_filled(project(status.position), 5., travelled_color);
    }
}

type LiveSample = (Instant, [Option<String>; WatchBindings::COUNT]);

const TRACE_WINDOW: Duration = Duration::from_secs(30);
const SAMPLE_MAX_AGE: Duration = Duration::from_secs(2);

#[derive(Default)]
struct StepTrace {
    samples: VecDeque<(Instant, Option<bool>)>,
    held_at: Option<Instant>,
}

impl StepTrace {
    fn record(&mut self, at: Instant, raw: Option<&str>) {
        if self.held_at.is_some() {
            return;
        }
        while self
            .samples
            .front()
            .is_some_and(|(time, _)| at.saturating_duration_since(*time) > TRACE_WINDOW)
            || self.samples.len() >= 256
        {
            self.samples.pop_front();
        }
        let level = match raw {
            Some("TRUE") => Some(true),
            Some("FALSE") => Some(false),
            _ => None,
        };
        self.samples.push_back((at, level));
    }

    fn show(&mut self, ui: &mut egui::Ui, now: Instant, fresh: bool) {
        ui.horizontal_wrapped(|ui| {
            if self.held_at.is_some() {
                if touch(ui, true, tr("Resume trace"), false) {
                    self.held_at = None;
                }
            } else if touch(ui, fresh && !self.samples.is_empty(), tr("Hold trace"), false) {
                self.held_at = Some(now);
            }
        });

        let end = self.held_at.unwrap_or(now);
        let (rect, _) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), 100.), egui::Sense::hover());
        let plot = rect.shrink2(egui::vec2(40.0_f32.min(rect.width() / 4.), 16.));
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 4., theme::editor());
        let guide = egui::Stroke::new(1.0_f32, theme::border());
        let trace = egui::Stroke::new(2.0_f32, theme::accent());
        let text = theme::muted();
        for (label, y) in [("ON", plot.top()), ("OFF", plot.bottom())] {
            painter.hline(plot.x_range(), y, guide);
            painter.text(
                egui::pos2(rect.left() + 6., y),
                egui::Align2::LEFT_CENTER,
                label,
                egui::FontId::proportional(11.),
                text,
            );
        }
        for seconds in [0., 10., 20., 30.] {
            let x = plot.right() - plot.width() * seconds / TRACE_WINDOW.as_secs_f32();
            painter.vline(x, plot.y_range(), guide);
            let label = if seconds == 0. {
                "0 s".into()
            } else {
                format!("−{seconds:.0} s")
            };
            painter.text(
                egui::pos2(x, rect.bottom() - 1.),
                egui::Align2::CENTER_BOTTOM,
                label,
                egui::FontId::proportional(11.),
                text,
            );
        }
        let mut previous: Option<(Instant, egui::Pos2)> = None;
        for &(at, level) in &self.samples {
            let age = end.saturating_duration_since(at);
            if age > TRACE_WINDOW {
                continue;
            }
            let Some(level) = level else {
                previous = None;
                continue;
            };
            let point = egui::pos2(
                plot.right() - plot.width() * age.as_secs_f32() / TRACE_WINDOW.as_secs_f32(),
                if level { plot.top() } else { plot.bottom() },
            );
            if let Some((_, start)) =
                previous.filter(|(last, _)| at.saturating_duration_since(*last) < SAMPLE_MAX_AGE)
            {
                let corner = egui::pos2(point.x, start.y);
                painter.line_segment([start, corner], trace);
                painter.line_segment([corner, point], trace);
            }
            painter.circle_filled(point, 2., trace.color);
            previous = Some((at, point));
        }
        procerion_ui::note(ui, tr("Sampled by Watch. The trace can miss edges between reads."));
    }
}

#[derive(Default)]
struct Live {
    adapter: PathBuf,
    ca: Option<PathBuf>,
    /// A CA certificate embedded in the chosen profile; a chosen file takes precedence.
    ca_pem: Option<String>,
    endpoint: String,
    username: String,
    password: String,
    saved_profile: Option<String>,
    profiles: Vec<profiles::Profile>,
    worker: Option<LiveWorker>,
    sample: Option<LiveSample>,
    step_trace: StepTrace,
    error: Option<String>,
}

impl Live {
    fn load_profiles(&mut self, path: &Path) -> Result<(), String> {
        let directory = path.parent().unwrap_or_else(|| Path::new("."));
        let base = if directory.file_name().is_some_and(|name| name == ".studio") {
            directory.parent().unwrap_or(directory)
        } else {
            directory
        };
        let profiles: Vec<_> = profiles::load_from(path)?
            .into_iter()
            .filter(|profile| {
                profile.adapter == "org.procerion.openplc"
                    && profile.endpoint.starts_with("https://")
                    && !profile.username.trim().is_empty()
            })
            .map(|mut profile| {
                if !profile.ca_path.is_empty() && Path::new(&profile.ca_path).is_relative() {
                    profile.ca_path = base.join(&profile.ca_path).to_string_lossy().into_owned();
                }
                profile
            })
            .collect();
        if profiles.is_empty() {
            return Err(tr("This file has no OpenPLC HTTPS profiles.").into());
        }
        self.profiles = profiles;
        self.error = None;
        Ok(())
    }

    fn apply_profile(&mut self, profile: profiles::Profile) {
        self.endpoint = profile.endpoint;
        self.username = profile.username;
        self.ca = (!profile.ca_path.is_empty()).then(|| PathBuf::from(&profile.ca_path));
        self.ca_pem = (!profile.ca_pem.is_empty()).then(|| profile.ca_pem.clone());
        self.password.clear();
        self.saved_profile = profile.remember_password.then_some(profile.name);
        self.error = None;
    }

    fn disconnect(&mut self) {
        if let Some((stop, _)) = self.worker.take() {
            let _ = stop.send(());
        }
        self.sample = None;
        self.step_trace = StepTrace::default();
        self.error = None;
    }

    fn connect(
        &mut self,
        map: procerion_cnc::visu::OpenPlcMap,
        bindings: procerion_cnc::visu::WatchBindings,
        use_saved_login: bool,
    ) {
        let adapter = self.adapter.clone();
        let ca = self.ca.clone();
        let mut options = plc_runtime_client::ConnectOptions {
            endpoint: self.endpoint.trim().into(),
            username: self.username.trim().into(),
            password: std::mem::take(&mut self.password),
            ca_pem: self.ca_pem.clone(),
            allow_loopback_http: false,
        };
        let saved_profile = self.saved_profile.clone();
        let (stop, stopped) = mpsc::channel();
        let (updates, receiver) = mpsc::sync_channel(1);
        self.error = None;
        self.sample = None;
        self.step_trace = StepTrace::default();
        self.worker = Some((stop, receiver));
        std::thread::spawn(move || {
            let poll = || -> Result<(), String> {
                if let Some(path) = ca {
                    let mut pem = String::new();
                    std::fs::File::open(path)
                        .and_then(|file| file.take(65537).read_to_string(&mut pem))
                        .map_err(|error| i18n::format("Could not open CA certificate: {}", &[&error.to_string()]))?;
                    if pem.len() > 65536 {
                        return Err(tr("CA certificate exceeds 64 KiB.").into());
                    }
                    options.ca_pem = Some(pem);
                }
                if use_saved_login {
                    let profile = plc_studio::profiles::Profile {
                        name: saved_profile.ok_or(tr("No Logic Studio profile is configured."))?,
                        adapter: "org.procerion.openplc".into(),
                        endpoint: options.endpoint.clone(),
                        username: options.username.clone(),
                        ..Default::default()
                    };
                    options.password = profile.password().map_err(|_| {
                        tr("Windows could not find the saved login for this OpenPLC profile.")
                    })?;
                }
                let mut client = plc_runtime_client::RpcClient::spawn(&adapter)?;
                client.connect(options)?;
                // The adapter reports generic debug capability separately from
                // OpenPLC Watch. The identity-checked read establishes availability.
                loop {
                    if !matches!(stopped.try_recv(), Err(mpsc::TryRecvError::Empty)) {
                        return Ok(());
                    }
                    let requested = Instant::now();
                    let values = map.read(&mut client, &bindings)?;
                    match updates.try_send(Ok((requested, values))) {
                        Ok(()) | Err(mpsc::TrySendError::Full(_)) => {}
                        Err(mpsc::TrySendError::Disconnected(_)) => return Ok(()),
                    }
                    if !matches!(
                        stopped.recv_timeout(Duration::from_millis(200)),
                        Err(mpsc::RecvTimeoutError::Timeout)
                    ) {
                        return Ok(());
                    }
                }
            };
            if let Err(error) = poll() {
                let _ = updates.send(Err(error));
            }
        });
    }

    fn show(&mut self, ui: &mut egui::Ui, screen: &Definition) {
        if let Some((_, receiver)) = &self.worker {
            match receiver.try_recv() {
                Ok(Ok(sample)) => {
                    self.step_trace
                        .record(sample.0, sample.1[WatchBindings::STEP_READBACK].as_deref());
                    self.sample = Some(sample);
                }
                Ok(Err(error)) => {
                    self.disconnect();
                    self.error = Some(error);
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.disconnect();
                    self.error = Some(tr("OpenPLC polling ended.").into());
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if self.worker.is_none() {
            procerion_ui::card(ui, tr("Connection to OpenPLC"), |ui| self.connection(ui, screen));
        }
        self.values(ui, screen);
    }

    /// Where the PLC is and who reads it.
    fn connection(&mut self, ui: &mut egui::Ui, screen: &Definition) {
            ui.horizontal_wrapped(|ui| {
                if !self.profiles.is_empty() {
                    let selected = self
                        .profiles
                        .iter()
                        .find(|profile| {
                            profile.endpoint == self.endpoint
                                && profile.username == self.username
                                && self.saved_profile.as_deref()
                                    == profile.remember_password.then_some(profile.name.as_str())
                        })
                        .map_or(tr("Choose profile…"), |profile| profile.name.as_str());
                    let mut choice = None;
                    egui::ComboBox::from_id_salt("openplc-profile")
                        .selected_text(selected)
                        .show_ui(ui, |ui| {
                            for profile in &self.profiles {
                                let label = format!("{} · {}", profile.name, profile.endpoint);
                                if ui.selectable_label(false, label).clicked() {
                                    choice = Some(profile.clone());
                                }
                            }
                        });
                    if let Some(profile) = choice {
                        self.apply_profile(profile);
                    }
                }
                if touch(ui, true, tr("Load Logic Studio profiles…"), false) {
                    if let Some(path) = rfd::FileDialog::new()
                        .set_file_name("connections.toml")
                        .add_filter("Logic Studio profiles", &["toml"])
                        .pick_file()
                    {
                        match self.load_profiles(&path) {
                            Ok(()) if self.profiles.len() == 1 => {
                                self.apply_profile(self.profiles[0].clone());
                            }
                            Ok(()) => {}
                            Err(error) => self.error = Some(error),
                        }
                    }
                }
            });
            egui::Grid::new("openplc-connection").num_columns(2).spacing([16., 8.]).show(ui, |ui| {
                if self.adapter.as_os_str().is_empty() {
                    procerion_ui::column(ui, tr("OpenPLC adapter"));
                    if touch(ui, true, tr("Locate adapter…"), false) {
                        if let Some(path) = rfd::FileDialog::new().pick_file() {
                            self.adapter = path;
                        }
                    }
                    ui.end_row();
                }
                procerion_ui::column(ui, tr("HTTPS address"));
                if ui
                    .add(
                        procerion_ui::field(&mut self.endpoint)
                            .hint_text(procerion_ui::hint("https://192.168.1.10:8443"))
                            .desired_width(300.),
                    )
                    .changed()
                {
                    self.saved_profile = None;
                    self.password.clear();
                }
                ui.end_row();
                procerion_ui::column(ui, tr("Username"));
                if ui.add(procerion_ui::field(&mut self.username).desired_width(300.)).changed() {
                    self.saved_profile = None;
                    self.password.clear();
                }
                ui.end_row();
                procerion_ui::column(ui, tr("Password"));
                ui.add(procerion_ui::field(&mut self.password).password(true).desired_width(300.));
                ui.end_row();
                procerion_ui::column(ui, tr("CA certificate"));
                ui.horizontal(|ui| {
                    if ui.button(tr("Choose PEM…")).clicked() {
                        if let Some(path) = rfd::FileDialog::new().pick_file() {
                            self.ca = Some(path);
                            self.ca_pem = None;
                        }
                    }
                    if let Some(ca) = &self.ca {
                        ui.label(ca.file_name().unwrap_or_default().to_string_lossy());
                        if ui.button(tr("Clear")).clicked() {
                            self.ca = None;
                        }
                    } else if self.ca_pem.is_some() {
                        ui.label(tr("Embedded in the profile"));
                        if ui.button(tr("Clear")).clicked() {
                            self.ca_pem = None;
                        }
                    }
                });
                ui.end_row();
            });
            let ready = !self.adapter.as_os_str().is_empty()
                && self.endpoint.trim().starts_with("https://")
                && !self.username.trim().is_empty();
            ui.horizontal_wrapped(|ui| {
                let use_saved = self.saved_profile.is_some()
                    && touch(ui, ready, tr("Connect with saved login"), true);
                let use_entered = touch(
                    ui,
                    ready && !self.password.is_empty(),
                    tr("Connect read-only"),
                    self.saved_profile.is_none(),
                );
                if use_saved || use_entered {
                    if let (Some(map), Some(bindings)) = (&screen.openplc, &screen.watch) {
                        self.connect(map.clone(), bindings.clone(), use_saved);
                    }
                }
            });
    }

    fn values(&mut self, ui: &mut egui::Ui, screen: &Definition) {
        let sample = self
            .sample
            .as_ref()
            .filter(|(time, _)| time.elapsed() < SAMPLE_MAX_AGE);
        let (status, color) = if sample.is_some() {
            (tr("Live PLC Watch"), theme::success())
        } else if self.worker.is_some() {
            (tr("Waiting for fresh PLC data"), theme::warning())
        } else {
            (tr("Disconnected"), theme::error())
        };
        let mut disconnect = false;
        ui.horizontal_wrapped(|ui| {
            state_line(ui, status, color);
            if self.worker.is_some() {
                disconnect = touch(ui, true, tr("Disconnect"), false);
            }
        });
        if let Some(error) = &self.error {
            procerion_ui::message(ui, theme::error(), error, None);
        }
        let labels = WatchBindings::LABELS.map(tr);
        let cards = std::array::from_fn::<_, 4, _>(|index| {
            let value = sample
                .and_then(|(_, values)| values[index].as_deref())
                .and_then(|raw| raw.parse::<f64>().ok())
                .filter(|value| value.is_finite())
                .map_or_else(
                    || "—".into(),
                    |value| {
                        if index == 3 {
                            format!("{value:.0}")
                        } else {
                            format!("{value:.3}")
                        }
                    },
                );
            (labels[index], value, if index == 3 { "rpm" } else { "mm" })
        });
        show_cards(ui, &cards);
        match sample.and_then(|(_, values)| values[WatchBindings::FAULT].as_deref()) {
            Some("TRUE") => {
                procerion_ui::message(ui, theme::error(), tr("Fault active"), None);
            }
            Some("FALSE") => {
                state_line(ui, tr("No fault"), theme::success());
            }
            _ => {
                state_line(ui, tr("Fault status unavailable"), theme::muted());
            }
        }
        if let Some(bindings) = &screen.watch {
            let paths = bindings.paths();
            if !paths[WatchBindings::AXIS_STAGE].is_empty() {
                let stage = sample
                    .and_then(|(_, values)| values[WatchBindings::AXIS_STAGE].as_deref())
                    .and_then(|raw| WatchBindings::diagnostic_value(WatchBindings::AXIS_STAGE, raw))
                    .map_or("—", tr);
                ui.label(egui::RichText::new(i18n::format("Axis stage · {}", &[stage])).size(18.));
            }
            let diagnostics: Vec<_> = [
                WatchBindings::COMMANDED_STEPS,
                WatchBindings::STEP_READBACK,
                WatchBindings::PROGRAM_LINE,
            ]
            .into_iter()
            .filter(|&index| !paths[index].is_empty())
            .map(|index| {
                let value = sample
                    .and_then(|(_, values)| values[index].as_deref())
                    .and_then(|raw| WatchBindings::diagnostic_value(index, raw))
                    .map_or("—", tr);
                (labels[index], value.to_owned(), "")
            })
            .collect();
            if !diagnostics.is_empty() {
                show_cards(ui, &diagnostics);
            }
            if !paths[WatchBindings::STEP_READBACK].is_empty() {
                let fresh = sample.is_some();
                let trace = &mut self.step_trace;
                procerion_ui::card(ui, tr("STEP readback · last 30 seconds"), |ui| {
                    trace.show(ui, Instant::now(), fresh);
                });
            }
        }
        if disconnect {
            self.disconnect();
        }
        if self.worker.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
    }
}

/// The jog steps of the wheel (mm per detent) and the code the pendant shows for each.
const STEPS: [(f64, u8); 4] = [(0.001, 0), (0.01, 1), (0.1, 2), (1., 3)];
/// How much a detent of the wheel changes the feed override in the Feed position, %.
const OVERRIDE_STEP: f64 = 5.;

/// What the pendant asks of the engine; [`Simulation::send`] and [`Simulation::send_engine`] do it.
#[derive(Debug, PartialEq)]
enum Ask {
    Start,
    Pause,
    Resume,
    Reset,
    Jog { axis: usize, distance: f64 },
    JogStop,
    Override(f64),
}

/// The pendant on the panel: the wheel jogs (in MPG mode) or changes the feed override, the
/// keys run the job. It is never a safety device.
struct PendantControl {
    pendant: Option<Pendant>,
    connected: bool,
    message: Option<String>,
    /// The wheel jogs only in MPG mode (the MPG key; off after connecting).
    mpg: bool,
    step: usize,
    selector: Selector,
    override_percent: f64,
}

impl PendantControl {
    fn new(pendant: Option<Pendant>) -> Self {
        Self { pendant, connected: false, message: None, mpg: false, step: 1, selector: Selector::Off, override_percent: 100. }
    }

    /// What the events ask, with the job's state (none: no job staged).
    fn take(&mut self, events: Vec<Event>, state: Option<RunState>) -> Vec<Ask> {
        let mut asks = Vec::new();
        for event in events {
            match event {
                Event::Connected => {
                    self.connected = true;
                    self.mpg = false;
                    self.message = Some(tr("Pendant connected. Press MPG mode to jog with the wheel.").into());
                }
                Event::Disconnected(reason) => {
                    if self.connected {
                        asks.push(Ask::JogStop);
                    }
                    self.connected = false;
                    self.message = (!reason.is_empty()).then_some(reason);
                }
                Event::Selected(selector) => {
                    if self.selector.axis().is_some() && self.selector != selector {
                        asks.push(Ask::JogStop);
                    }
                    self.selector = selector;
                }
                Event::Wheel { selector, detents } => match selector {
                    Selector::Feed => {
                        self.override_percent = (self.override_percent + f64::from(detents) * OVERRIDE_STEP).clamp(0., 200.);
                        asks.push(Ask::Override(self.override_percent));
                    }
                    selector => match selector.axis() {
                        Some(axis) if self.mpg => {
                            asks.push(Ask::Jog { axis, distance: f64::from(detents) * STEPS[self.step].0 });
                        }
                        Some(_) => self.message = Some(tr("Press MPG mode to jog with the wheel.").into()),
                        None => self.message = Some(i18n::format("The wheel does nothing in {}.", &[&selector.label()])),
                    },
                },
                Event::Pressed(key) => match key {
                    Key::StartPause => asks.extend(match state {
                        Some(RunState::Staged | RunState::Complete) => Some(Ask::Start),
                        Some(RunState::Running | RunState::Holding) => Some(Ask::Pause),
                        Some(RunState::Paused) => Some(Ask::Resume),
                        None => {
                            self.message = Some(tr("No job is staged.").into());
                            None
                        }
                    }),
                    Key::Stop => {
                        if matches!(state, Some(RunState::Running | RunState::Holding)) {
                            asks.push(Ask::Pause);
                        }
                        asks.push(Ask::JogStop);
                    }
                    Key::Reset | Key::Rewind => {
                        if state.is_some_and(|state| state != RunState::Staged) {
                            asks.push(Ask::Reset);
                        }
                    }
                    Key::StepPlus => {
                        self.step = (self.step + 1) % STEPS.len();
                        self.message = Some(i18n::format("Jog step {} mm.", &[&STEPS[self.step].0.to_string()]));
                    }
                    Key::MpgMode => {
                        self.mpg = !self.mpg;
                        if !self.mpg {
                            asks.push(Ask::JogStop);
                        }
                        self.message = Some(if self.mpg { tr("MPG mode: the wheel jogs.") } else { tr("MPG mode off.") }.into());
                    }
                    other => self.message = Some(i18n::format("{}: not supported yet.", &[&other.label()])),
                },
                Event::Released(_) => {}
            }
        }
        asks
    }

    fn display(&self, position: Option<[f64; 3]>, speed: f64, override_percent: f64) -> Display {
        let position = position.unwrap_or_default();
        Display {
            work: position,
            machine: position,
            feed_override: override_percent,
            spindle_override: 100.,
            feed: speed,
            spindle: 0.,
            step: STEPS[self.step].1,
        }
    }

    /// The pendant's state in the status line; nothing on a panel without one.
    fn show(&self, ui: &mut egui::Ui) {
        if self.pendant.is_none() {
            return;
        }
        if self.connected {
            procerion_ui::dot(ui, theme::success());
            ui.label(i18n::format(
                "Pendant · {} · step {} mm",
                &[&self.selector.label(), &STEPS[self.step].0.to_string()],
            ));
            let (text, color) = if self.mpg {
                (tr("MPG on"), theme::accent())
            } else {
                (tr("MPG off"), theme::muted())
            };
            procerion_ui::pill(ui, text, color);
        } else {
            procerion_ui::dot(ui, theme::muted());
            procerion_ui::note(ui, tr("Pendant not connected"));
        }
        if let Some(message) = &self.message {
            procerion_ui::note(ui, message);
        }
    }
}

impl Simulation {
    /// Does what the pendant asks.
    fn ask(&mut self, ask: Ask) {
        let revision = self.job.as_ref().map(|job| job.revision.clone());
        match (ask, revision) {
            (Ask::Start, Some(revision)) => self.send(SimAction::Start(revision)),
            (Ask::Pause, Some(revision)) => self.send(SimAction::Pause(revision)),
            (Ask::Resume, Some(revision)) => self.send(SimAction::Resume(revision)),
            (Ask::Reset, Some(revision)) => self.send(SimAction::Reset(revision)),
            (Ask::Jog { axis, distance }, _) => {
                self.send_engine("cnc.jog", serde_json::json!({"axis": axis, "distance_mm": distance}))
            }
            (Ask::JogStop, _) => {
                if self.worker.is_some() {
                    self.send_engine("cnc.jog_stop", serde_json::json!({}));
                }
            }
            (Ask::Override(percent), _) => self.send_engine("cnc.override", serde_json::json!({"percent": percent})),
            _ => {}
        }
    }

    fn state(&self) -> Option<RunState> {
        let job = self.job.as_ref()?;
        self.telemetry
            .as_ref()
            .filter(|(at, status)| at.elapsed() < Duration::from_secs(2) && status.revision == job.revision)
            .map(|(_, status)| status.state)
    }

    /// The speed and the override in effect, for the pendant's display.
    fn speed_and_override(&self) -> (f64, f64) {
        let fresh = |at: &Instant| at.elapsed() < Duration::from_secs(2);
        match (self.position.as_ref().filter(|(at, _)| fresh(at)), self.telemetry.as_ref().filter(|(at, _)| fresh(at))) {
            (_, Some((_, status))) if status.state == RunState::Running || status.state == RunState::Holding => {
                (status.speed_mm_min, status.override_percent)
            }
            (Some((_, now)), _) => (now.speed_mm_min, now.override_percent),
            (None, Some((_, status))) => (status.speed_mm_min, status.override_percent),
            (None, None) => (0., 100.),
        }
    }
}

struct Panel {
    screen: Definition,
    pendant: PendantControl,
    live: Live,
    simulation: Simulation,
    file_error: Option<String>,
    connected: bool,
    stalled: bool,
    fault: bool,
    fullscreen: bool,
    started: Instant,
    last_sample: Option<(Instant, Snapshot)>,
}

impl Panel {
    fn new(path: Option<&Path>) -> Self {
        let result = path.map_or_else(|| Ok(Definition::default()), open_screen);
        let (screen, file_error) = match result {
            Ok(screen) => (screen, None),
            Err(error) => (Definition::default(), Some(error)),
        };
        Self {
            screen,
            simulation: Simulation::default(),
            pendant: PendantControl::new(None),
            live: Live {
                adapter: bundled_adapter().unwrap_or_default(),
                ..Live::default()
            },
            file_error,
            connected: true,
            stalled: false,
            fault: false,
            fullscreen: false,
            started: Instant::now(),
            last_sample: None,
        }
    }

    fn fresh_sample(&self, now: Instant) -> Option<&Snapshot> {
        self.last_sample
            .as_ref()
            .filter(|(time, _)| {
                self.connected && now.duration_since(*time) < Duration::from_secs(1)
            })
            .map(|(_, value)| value)
    }

    fn update_sample(&mut self, now: Instant) {
        if !self.connected || self.stalled {
            return;
        }
        if self
            .last_sample
            .as_ref()
            .is_some_and(|(time, _)| now.duration_since(*time) < Duration::from_millis(100))
        {
            return;
        }
        let t = now.duration_since(self.started).as_secs_f64();
        let (position, spindle_actual) = if self.fault {
            let position = self
                .last_sample
                .as_ref()
                .map_or([0.; 3], |(_, sample)| sample.position);
            (position, 0.)
        } else {
            (
                [
                    50. + 40. * (t * 0.6).sin(),
                    30. + 20. * (t * 0.4).cos(),
                    8. + 5. * (t * 0.8).sin(),
                ],
                1200. + 35. * (t * 1.4).sin(),
            )
        };
        self.last_sample = Some((
            now,
            Snapshot {
                position,
                spindle_actual,
                spindle_reference: 1200.,
                fault: self.fault,
            },
        ));
    }
}

/// A button for a finger: high, and in the accent colour when it is what the panel is for now.
fn touch(ui: &mut egui::Ui, enabled: bool, label: &str, primary: bool) -> bool {
    let button = if primary {
        egui::Button::new(egui::RichText::new(label).color(theme::on_accent())).fill(theme::accent())
    } else {
        egui::Button::new(label)
    };
    ui.add_enabled(enabled, button.min_size(egui::vec2(112., 44.))).clicked()
}

/// The state the panel is in, large enough to be read from the machine.
fn state_line(ui: &mut egui::Ui, text: &str, color: egui::Color32) {
    ui.horizontal(|ui| {
        procerion_ui::dot(ui, color);
        ui.label(egui::RichText::new(text).strong().size(18.).color(color));
    });
}

fn axis_cards(position: Option<[f64; 3]>) -> [(&'static str, String, &'static str); 3] {
    std::array::from_fn(|index| {
        let value = position.map_or_else(|| "—".into(), |position| format!("{:.3}", position[index]));
        (["X", "Y", "Z"][index], value, "mm")
    })
}

fn value_card(ui: &mut egui::Ui, title: &str, value: String, unit: &str) {
    egui::Frame::new()
        .fill(theme::panel())
        .stroke(egui::Stroke::new(1_f32, theme::border()))
        .corner_radius(6)
        .inner_margin(12)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let axis = ["X", "Y", "Z"].iter().position(|name| *name == title);
            let color = axis.map_or(theme::muted(), theme::axis);
            ui.label(egui::RichText::new(title).size(15.).color(color));
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(value).monospace().size(30.).color(theme::text()));
                procerion_ui::note(ui, unit);
            });
        });
}

fn show_cards(ui: &mut egui::Ui, cards: &[(&str, String, &str)]) {
    let width = ui.available_width();
    let columns = if width >= 820. {
        cards.len().clamp(1, 4)
    } else if width >= 560. && cards.len() == 3 {
        3
    } else if width >= 410. {
        2
    } else {
        1
    };
    for row in cards.chunks(columns) {
        ui.columns(columns, |cells| {
            for ((title, value, unit), cell) in row.iter().zip(cells) {
                value_card(cell, title, value.clone(), unit);
            }
        });
    }
}

impl eframe::App for Panel {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        let now = Instant::now();
        self.simulation.update(ctx);
        if let Some(events) = self.pendant.pendant.as_ref().map(Pendant::events) {
            if events.iter().any(|event| matches!(event, Event::Connected)) && self.simulation.worker.is_none() {
                // The pendant jogs the engine without a job: connect to it.
                self.simulation.send_engine("cnc.position", serde_json::json!({}));
            }
            for ask in self.pendant.take(events, self.simulation.state()) {
                self.simulation.ask(ask);
            }
            let (speed, override_percent) = self.simulation.speed_and_override();
            let display = self.pendant.display(self.simulation.machine_position(), speed, override_percent);
            if let Some(pendant) = &self.pendant.pendant {
                pendant.show(display);
            }
            ctx.request_repaint_after(Duration::from_millis(50));
        }
        self.frame(ctx, now);
        if self.connected && self.screen.watch.is_none() && self.file_error.is_none() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }
}

impl Panel {
    /// One frame of the window.
    fn frame(&mut self, ctx: &egui::Context, now: Instant) {
        procerion_ui::follow(ctx);
        let bar = |vertical| {
            egui::Frame::new().fill(theme::panel()).inner_margin(egui::Margin::symmetric(14, vertical))
        };
        egui::TopBottomPanel::top("cnc-panel-top").frame(bar(8)).show(ctx, |ui| self.commands(ctx, ui));
        egui::TopBottomPanel::bottom("cnc-panel-status").frame(bar(4)).show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                let source = if self.simulation.visible() {
                    if self.simulation.network_address.trim().is_empty() {
                        tr("Local CNC simulation runtime").to_owned()
                    } else {
                        i18n::format("CNC runtime · {}", &[self.simulation.network_address.trim()])
                    }
                } else if self.screen.openplc.is_some() {
                    tr("OpenPLC · Read-only Watch").to_owned()
                } else {
                    tr("Virtual CNC signals").to_owned()
                };
                procerion_ui::note(ui, source);
                if self.pendant.pendant.is_some() {
                    ui.separator();
                }
                self.pendant.show(ui);
            });
        });
        let page = egui::Frame::new().fill(theme::editor()).inner_margin(egui::Margin::symmetric(14, 12));
        egui::CentralPanel::default().frame(page).show(ctx, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 8.;
                self.contents(ui, now);
            });
        });
    }

    /// The title and the panel's commands.
    fn commands(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(26., 44.), egui::Sense::hover());
            theme::mill(ui.painter(), egui::Rect::from_center_size(rect.center(), egui::vec2(24., 24.)));
            let title = self.simulation.job.as_ref().map_or(&self.screen.title, |job| &job.title);
            // The standard title follows the language; one the user wrote stands as it is.
            let standard = *title == Definition::default().title;
            let title = if standard { tr("CNC operator panel") } else { title };
            ui.label(egui::RichText::new(title).size(22.));
            ui.separator();
            let free = !self.simulation.running() && self.simulation.pending_stage.is_none();
            if touch(ui, free, tr("Open simulation job…"), false) {
                if let Some(path) = rfd::FileDialog::new().add_filter("CNC simulation job", &["json"]).pick_file() {
                    self.simulation.stage(&path);
                    if self.simulation.pending_stage == Some(true) {
                        self.live.disconnect();
                    }
                }
            }
            if self.simulation.visible() {
                if touch(ui, true, tr("Close simulation"), false) {
                    self.simulation = Simulation {
                        network_address: std::mem::take(&mut self.simulation.network_address),
                        ..Simulation::default()
                    };
                }
            } else {
                if touch(ui, true, tr("Open screen…"), false) {
                    self.open_screen_file();
                }
                let button = egui::Button::new(tr("Simulation connection")).min_size(egui::vec2(112., 44.));
                egui::menu::menu_custom_button(ui, button, |ui| {
                    procerion_ui::column(ui, tr("TCP address of the CNC runtime"));
                    ui.add(
                        procerion_ui::field(&mut self.simulation.network_address)
                            .hint_text(procerion_ui::hint("127.0.0.1:8765"))
                            .desired_width(240.),
                    );
                    procerion_ui::note(ui, tr("Empty: a simulation on this computer."));
                });
            }
            let label = if self.fullscreen { tr("Exit fullscreen") } else { tr("Fullscreen") };
            if touch(ui, true, label, false) {
                self.fullscreen = !self.fullscreen;
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.fullscreen));
            }
        });
    }

    fn open_screen_file(&mut self) {
        let Some(path) = rfd::FileDialog::new().add_filter("CNC panel", &["json"]).pick_file() else {
            return;
        };
        self.live.disconnect();
        self.live.password.clear();
        match open_screen(&path) {
            Ok(screen) => {
                self.screen = screen;
                self.file_error = None;
            }
            Err(error) => self.file_error = Some(error),
        }
    }

    fn contents(&mut self, ui: &mut egui::Ui, now: Instant) {
        if self.simulation.visible() {
            self.simulation.show(ui);
            return;
        }
        if let Some(error) = &self.file_error {
            procerion_ui::message(ui, theme::error(), error, None);
            return;
        }
        if self.screen.openplc.is_some() {
            self.live.show(ui, &self.screen);
            return;
        }
        if self.screen.watch.is_some() {
            procerion_ui::empty(
                ui,
                theme::mill,
                tr("The screen has no PLC build"),
                tr("Export an OpenPLC panel from Logic Studio to use these PLC Watch bindings."),
                None,
            );
            return;
        }
        self.demo(ui, now);
    }

    /// Without a PLC or a job: moving values that show what the panel looks like.
    fn demo(&mut self, ui: &mut egui::Ui, now: Instant) {
        self.update_sample(now);
        let sample = self.fresh_sample(now);
        let (status, color) = if !self.connected {
            (tr("Disconnected"), theme::error())
        } else if sample.is_none() {
            (tr("Stale data"), theme::warning())
        } else {
            (tr("Live demo"), theme::success())
        };
        state_line(ui, status, color);
        let mut cards: Vec<_> = self
            .screen
            .positions
            .iter()
            .map(|binding| {
                let value = sample.map_or_else(|| "—".into(), |value| format!("{:.3}", binding.read(value)));
                (tr(binding.label()), value, "mm")
            })
            .collect();
        let binding = self.screen.spindle;
        let speed = sample.map_or_else(|| "—".into(), |value| format!("{:.0}", binding.read(value)));
        cards.push((tr(binding.label()), speed, "rpm"));
        show_cards(ui, &cards);
        match sample {
            Some(value) if value.fault => {
                procerion_ui::message(ui, theme::error(), tr("Spindle fault · Virtual drive"), None);
            }
            Some(_) => state_line(ui, tr("Spindle ready"), theme::success()),
            None => state_line(ui, tr("Spindle status unavailable"), theme::muted()),
        }
        procerion_ui::card(ui, tr("Try the panel"), |ui| {
            procerion_ui::note(ui, tr("The values are made up. See what the panel shows when the connection or the drive fails."));
            ui.horizontal_wrapped(|ui| {
                let label = if self.connected { tr("Disconnect demo") } else { tr("Connect demo") };
                if touch(ui, true, label, false) {
                    self.connected = !self.connected;
                    self.last_sample = None;
                    self.stalled = false;
                }
                if self.connected {
                    let label = if self.stalled { tr("Resume updates") } else { tr("Pause updates") };
                    if touch(ui, true, label, false) {
                        self.stalled = !self.stalled;
                    }
                    let label = if self.fault { tr("Clear demo fault") } else { tr("Simulate fault") };
                    if touch(ui, true, label, false) {
                        self.fault = !self.fault;
                    }
                }
            });
        });
    }
}

fn bundled_adapter() -> Option<PathBuf> {
    let panel = std::env::current_exe().ok()?;
    let file = if cfg!(windows) {
        "procerion-openplc.exe"
    } else {
        "procerion-openplc"
    };
    let adapter = panel.parent()?.join(file);
    adapter.is_file().then_some(adapter)
}

fn discover_profiles() -> Option<PathBuf> {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(Path::to_path_buf));
    [std::env::current_dir().ok(), exe_dir]
        .into_iter()
        .flatten()
        .find_map(|root| {
            root.ancestors()
                .map(|parent| parent.join(".studio").join("connections.toml"))
                .find(|candidate| candidate.is_file())
        })
}

fn main() -> eframe::Result {
    let mut args = std::env::args_os().skip(1);
    let path = args.next();
    if path.as_deref() == Some(std::ffi::OsStr::new("--cnc-sim-runtime")) {
        return procerion_cnc::simulation::serve_runtime()
            .map_err(|error| eframe::Error::AppCreation(Box::new(error)));
    }
    if path.as_deref() == Some(std::ffi::OsStr::new("--cnc-sim-listen")) {
        let address = args
            .next()
            .and_then(|value| value.into_string().ok())
            .unwrap_or_default();
        return procerion_cnc::simulation::serve_tcp(&address)
            .map_err(|error| eframe::Error::AppCreation(Box::new(error)));
    }
    // No screen or job first: what stands there is an option.
    let (path, first) = match path {
        Some(first) if first.to_string_lossy().starts_with("--") => (None, Some(first)),
        path => (path, None),
    };
    let mut args = first.into_iter().chain(args);
    i18n::load();
    let mut cnc_runtime = None;
    let mut endpoint = None;
    let mut username = None;
    let mut ca = None;
    let mut saved_profile = None;
    let mut no_pendant = false;
    while let Some(flag) = args.next() {
        match flag.to_str() {
            Some("--no-pendant") => no_pendant = true,
            // Read by i18n::load.
            Some("--language") => drop(args.next()),
            Some("--cnc-runtime") => {
                cnc_runtime = args.next().and_then(|value| value.into_string().ok())
            }
            Some("--endpoint") => endpoint = args.next().and_then(|value| value.into_string().ok()),
            Some("--username") => username = args.next().and_then(|value| value.into_string().ok()),
            Some("--ca") => ca = args.next().map(PathBuf::from),
            Some("--saved-profile") => {
                saved_profile = args.next().and_then(|value| value.into_string().ok());
            }
            _ => break,
        }
    }
    eframe::run_native(
        "Procerion CNC Panel",
        eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default().with_icon(procerion_ui::icon()).with_inner_size([1000., 720.]).with_min_inner_size([420., 400.]),
            ..Default::default()
        },
        Box::new(move |creation| {
            procerion_ui::start(&creation.egui_ctx);
            let screen_path = path.as_deref().map(Path::new);
            let job_path =
                screen_path.filter(|path| path.to_string_lossy().ends_with(".cnc-sim.json"));
            let mut panel = Panel::new(screen_path.filter(|_| job_path.is_none()));
            if !no_pendant {
                panel.pendant = PendantControl::new(Some(Pendant::start()));
            }
            panel.simulation.network_address = cnc_runtime.unwrap_or_default();
            if let Some(path) = job_path {
                panel.simulation.stage(path);
            }
            if let Some(file) = discover_profiles() {
                match panel.live.load_profiles(&file) {
                    Ok(())
                        if panel.live.profiles.len() == 1
                            && endpoint.is_none()
                            && username.is_none()
                            && ca.is_none()
                            && saved_profile.is_none() =>
                    {
                        panel.live.apply_profile(panel.live.profiles[0].clone());
                    }
                    Ok(()) => {}
                    Err(error) => panel.live.error = Some(error),
                }
            }
            if let Some(endpoint) = endpoint {
                panel.live.endpoint = endpoint;
            }
            if let Some(username) = username {
                panel.live.username = username;
            }
            if let Some(ca) = ca {
                panel.live.ca = Some(ca);
            }
            if saved_profile.is_some() {
                panel.live.saved_profile = saved_profile;
            }
            Ok(Box::new(panel))
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simulation_status_does_not_toggle_command_pending() {
        use procerion_cnc::simulation::Move;
        let job = Job::new(
            "Test".into(),
            "G0 X1".into(),
            [[0., 10.]; 3],
            vec![Move {
                line: 1,
                dwell: false,
                seconds: 1.,
                to: [1., 0., 0.],
            }],
        )
        .unwrap();
        let status = || {
            SimEvent::Status(Ok((
                None,
                Instant::now(),
                Telemetry {
                    revision: job.revision.clone(),
                    state: RunState::Staged,
                    line: None,
                    dwell: false,
                    progress: None,
                    position: [0.; 3],
                    step: None,
                    reason: None,
                    speed_mm_min: 0.,
                    override_percent: 100.,
                },
            )))
        };
        let mut simulation = Simulation {
            job: Some(job.clone()),
            ..Default::default()
        };
        simulation.apply_event(status());
        assert!(simulation.telemetry.is_some());
        assert_eq!(simulation.pending_stage, None);
        simulation.pending_stage = Some(false);
        simulation.apply_event(status());
        assert_eq!(simulation.pending_stage, Some(false));
    }

    /// Draws the window to look at: `PROCERION_UI_PREVIEW` is the folder.
    #[test]
    #[ignore]
    fn write_previews_of_the_window() {
        use procerion_cnc::simulation::Move;
        use procerion_ui::preview;
        let out = preview::folder().expect("PROCERION_UI_PREVIEW");
        let _ = tr("Auto");
        procerion_i18n::set_code(&std::env::var("PROCERION_LANGUAGE").unwrap_or_default());
        let step = |line, to| Move { line, dwell: false, seconds: 2., to };
        let source = "(Pocket)\nG21 G90\nG0 X20 Y20 Z10\nG1 X120 Y20 F1200\nG1 X120 Y80\nG1 X20 Y80\nG1 X20 Y20\nM30";
        let moves = vec![
            step(3, [20., 20., 10.]),
            step(4, [120., 20., 10.]),
            step(5, [120., 80., 10.]),
            step(6, [20., 80., 10.]),
            step(7, [20., 20., 10.]),
        ];
        let job = Job::new("Pocket".into(), source.into(), [[0., 600.]; 3], moves).unwrap();
        for (look, palette) in [("dark", procerion_ui::Palette::DARK), ("light", procerion_ui::Palette::LIGHT)] {
            let draw = |name: &str, size: [f32; 2], panel: &mut Panel| {
                let ctx = egui::Context::default();
                procerion_ui::fix(&ctx, palette);
                let svg = preview::render(&ctx, size.into(), |ctx| panel.frame(ctx, Instant::now()));
                std::fs::write(out.join(format!("panel-{look}-{name}.svg")), svg).unwrap();
            };
            let mut panel = Panel::new(None);
            draw("demo", [1000., 560.], &mut panel);
            draw("small", [480., 760.], &mut panel);
            panel.simulation.job = Some(job.clone());
            panel.simulation.refusal = Some("Let the jogged axis stop before a start.".into());
            panel.simulation.telemetry = Some((
                Instant::now(),
                Telemetry {
                    revision: job.revision.clone(),
                    state: RunState::Holding,
                    line: Some(5),
                    dwell: false,
                    progress: serde_json::from_value(serde_json::json!({"elapsed_seconds": 4.6, "total_seconds": 10.0})).ok(),
                    position: [120., 42., 10.],
                    step: Some(2),
                    reason: Some("Feed hold from the PLC.".into()),
                    speed_mm_min: 840.,
                    override_percent: 90.,
                },
            ));
            draw("job", [1000., 1080.], &mut panel);
            let mut panel = Panel::new(None);
            let map = procerion_cnc::visu::OpenPlcMap { md5: String::new(), variables: Vec::new() };
            panel.screen.openplc = Some(map);
            let path = |name: &str| format!("Main.{name}");
            panel.screen.watch = Some(WatchBindings { axis_stage: path("Stage"), step_readback: path("Step"), commanded_steps: path("Steps"), ..Default::default() });
            draw("openplc", [1000., 900.], &mut panel);
        }
    }

    #[test]
    fn trace_retains_recent_levels_and_freezes_at_hold() {
        let mut trace = StepTrace::default();
        let start = Instant::now();
        trace.record(start, Some("FALSE"));
        let later = start + TRACE_WINDOW + Duration::from_millis(200);
        trace.record(later, Some("TRUE"));
        assert_eq!(
            trace.samples.iter().copied().collect::<Vec<_>>(),
            vec![(later, Some(true))]
        );
        trace.held_at = Some(later);
        trace.record(later + Duration::from_secs(1), Some("FALSE"));
        assert_eq!(trace.samples.back(), Some(&(later, Some(true))));
        trace.held_at = None;
        trace.record(later + Duration::from_secs(2), None);
        assert_eq!(trace.samples.back().unwrap().1, None);
    }

    #[test]
    fn switching_profiles_clears_manual_password_and_respects_saved_login() {
        let mut live = Live {
            password: "previous".into(),
            ..Live::default()
        };
        let mut profile = profiles::Profile {
            name: "Bench".into(),
            endpoint: "https://localhost:8443".into(),
            username: "operator".into(),
            ca_path: "bench.pem".into(),
            remember_password: true,
            ..Default::default()
        };
        live.apply_profile(profile.clone());
        assert!(live.password.is_empty());
        assert_eq!(live.saved_profile.as_deref(), Some("Bench"));
        assert_eq!(live.ca.as_deref(), Some(Path::new("bench.pem")));
        profile.remember_password = false;
        profile.ca_path.clear();
        live.apply_profile(profile);
        assert!(live.saved_profile.is_none());
        assert!(live.ca.is_none());
    }

    #[test]
    fn stopped_updates_expire_and_disconnect_suppresses_even_fresh_values() {
        let mut panel = Panel::new(None);
        let now = panel.started;
        panel.update_sample(now);
        assert!(panel.fresh_sample(now).is_some());
        panel.stalled = true;
        let later = now + Duration::from_secs(1);
        panel.update_sample(later);
        assert!(panel.fresh_sample(later).is_none());
        panel.stalled = false;
        panel.update_sample(later);
        assert!(panel.fresh_sample(later).is_some());
        panel.connected = false;
        assert!(panel.fresh_sample(later).is_none());
    }

    #[test]
    fn the_pendant_jogs_in_mpg_mode_steps_changes_the_override_and_runs_the_job() {
        let mut control = PendantControl::new(None);
        let wheel = |selector, detents| Event::Wheel { selector, detents };
        assert!(control.take(vec![Event::Connected, Event::Selected(Selector::X), wheel(Selector::X, 1)], None).is_empty());
        assert!(control.message.as_deref().unwrap().contains("MPG"));
        assert_eq!(control.take(vec![Event::Pressed(Key::MpgMode), wheel(Selector::X, 3)], None), [Ask::Jog { axis: 0, distance: 0.03 }]);
        assert_eq!(
            control.take(vec![Event::Released(Key::MpgMode), Event::Pressed(Key::StepPlus), Event::Selected(Selector::Z), wheel(Selector::Z, -2)], None),
            [Ask::JogStop, Ask::Jog { axis: 2, distance: -0.2 }]
        );
        assert_eq!(control.take(vec![Event::Selected(Selector::Feed), wheel(Selector::Feed, -3)], None), [Ask::JogStop, Ask::Override(85.)]);
        assert!(control.take(vec![wheel(Selector::Spindle, 1)], None).is_empty());
        // The keys run the job after its state.
        let key = |key| vec![Event::Pressed(key)];
        assert_eq!(control.take(key(Key::StartPause), Some(RunState::Staged)), [Ask::Start]);
        assert_eq!(control.take(key(Key::StartPause), Some(RunState::Running)), [Ask::Pause]);
        assert_eq!(control.take(key(Key::StartPause), Some(RunState::Paused)), [Ask::Resume]);
        assert_eq!(control.take(key(Key::Stop), Some(RunState::Running)), [Ask::Pause, Ask::JogStop]);
        assert_eq!(control.take(key(Key::Reset), Some(RunState::Paused)), [Ask::Reset]);
        assert!(control.take(key(Key::Reset), Some(RunState::Staged)).is_empty());
        assert!(control.take(key(Key::SafeZ), None).is_empty());
        assert!(control.message.as_deref().unwrap().contains("not supported"));
        // Unplugged: whatever was jogged stops; plugged in again, MPG is off.
        assert_eq!(control.take(vec![Event::Disconnected("gone".into())], None), [Ask::JogStop]);
        assert!(control.take(vec![Event::Connected, Event::Selected(Selector::Y), wheel(Selector::Y, 1)], None).is_empty());
        assert_eq!(control.display(Some([1., 2., 3.]), 600., 85.).machine, [1., 2., 3.]);
    }
}

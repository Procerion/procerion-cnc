//! The engine's threads: the motion cycle, the exchange with the program and the job port.
//!
//! The motion thread never waits for the network: it reads the PLC's permission from the
//! [`Plc`] link's last values (a lock, no request) and the exchange thread writes the status.
use crate::config::{outputs, value_number, Point, Signals};
use crate::engine::{Engine, Permits};
use plc_runtime_client::service::Plc;
use plc_runtime_client::IecValue;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The engine, shared by the threads.
pub type Shared = Arc<Mutex<Engine>>;

/// What the PLC allows, from the link's last values. Without contact (or without a value for
/// Enable) the machine may not move.
pub fn permits(plc: &dyn Plc, signals: &Signals) -> Permits {
    let contact = plc.problem().is_none();
    let boolean = |point: &Point| match plc.value(&point.path) {
        Some(IecValue::Bool(v)) => Some(v),
        _ => None,
    };
    let enable = boolean(&signals.enable);
    let feed_hold = if signals.feed_hold.is_set() { boolean(&signals.feed_hold) } else { Some(false) };
    let feed_override = if signals.override_percent.is_set() {
        plc.value(&signals.override_percent.path).as_ref().and_then(value_number).map(|v| v / 100.)
    } else {
        Some(1.)
    };
    Permits {
        enable: enable == Some(true),
        // A hold that cannot be read holds.
        feed_hold: feed_hold != Some(false),
        feed_override: feed_override.filter(|v| v.is_finite()).unwrap_or(0.),
        contact: contact && enable.is_some(),
    }
}

/// Sets the motion thread's real-time priority (Linux, SCHED_FIFO).
fn realtime(priority: u8) -> Result<(), String> {
    if priority == 0 {
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    unsafe {
        let param = libc::sched_param { sched_priority: i32::from(priority) };
        if libc::sched_setscheduler(0, libc::SCHED_FIFO, &param) != 0 {
            return Err(format!("real-time priority {priority}: {}", std::io::Error::last_os_error()));
        }
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    Err(format!("real-time priority {priority} is only taken on Linux"))
}

/// The motion cycle: every `cycle` the engine advances with the permits `permits` gives, until
/// `stop`.
pub fn motion(
    engine: Shared,
    cycle: Duration,
    priority: u8,
    permits: impl Fn() -> Permits + Send + 'static,
    stop: Arc<AtomicBool>,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    std::thread::Builder::new().name("procerion-cnc-motion".into()).spawn(move || {
        if let Err(error) = realtime(priority) {
            eprintln!("procerion-cnc-engine: {error}; the motion runs at normal priority");
        }
        let mut last = Instant::now();
        let mut next = last + cycle;
        let mut late = 0_u64;
        while !stop.load(Ordering::SeqCst) {
            let now = Instant::now();
            if next > now {
                std::thread::sleep(next - now);
            }
            let now = Instant::now();
            // A late cycle advances by the time that went, at most four cycles.
            let dt = now.duration_since(last).min(cycle * 4).as_secs_f64();
            last = now;
            next += cycle;
            if now > next + cycle {
                late += 1;
                if late.is_power_of_two() {
                    eprintln!("procerion-cnc-engine: the motion cycle was late {late} times");
                }
                next = now + cycle;
            }
            let permits = permits();
            engine.lock().unwrap_or_else(|e| e.into_inner()).step(dt, permits);
        }
    })
}

/// How often a position is written at most, so a moving machine does not flood the runtime.
const POSITION_EVERY: Duration = Duration::from_millis(100);

/// The exchange with the program: writes the status every `interval` when it changed.
pub fn exchange(
    engine: Shared,
    plc: Arc<dyn Plc>,
    signals: Signals,
    interval: Duration,
    stop: Arc<AtomicBool>,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    std::thread::Builder::new().name("procerion-cnc-exchange".into()).spawn(move || {
        let mut written: std::collections::HashMap<String, (IecValue, Instant)> = Default::default();
        let mut problem = None;
        while !stop.load(Ordering::SeqCst) {
            std::thread::sleep(interval);
            if plc.problem().is_some() {
                // Written again when the contact is back.
                written.clear();
                continue;
            }
            let (values, moving) = {
                let engine = engine.lock().unwrap_or_else(|e| e.into_inner());
                let status = engine.status().ok();
                (outputs(&signals, status.as_ref(), engine.moving(), engine.position()), engine.moving())
            };
            let positions = [&signals.position_x, &signals.position_y, &signals.position_z]
                .map(|p| p.path.to_ascii_uppercase());
            for (point, value) in values {
                let key = point.path.to_ascii_uppercase();
                let now = Instant::now();
                let due = match written.get(&key) {
                    None => true,
                    Some((old, _)) if *old == value => false,
                    // A standing machine's position is written at once.
                    Some((_, at)) => !moving || !positions.contains(&key) || now.duration_since(*at) >= POSITION_EVERY,
                };
                if !due {
                    continue;
                }
                match plc.write(&point.path, value.clone()) {
                    Ok(()) => {
                        written.insert(key, (value, now));
                        problem = None;
                    }
                    Err(error) => {
                        if problem.as_ref() != Some(&error) {
                            eprintln!("procerion-cnc-engine: writing {}: {error}", point.path);
                            problem = Some(error);
                        }
                    }
                }
            }
        }
    })
}

/// Answers one panel's requests until it closes the connection.
pub fn serve_session(
    engine: &Shared,
    input: &mut impl std::io::BufRead,
    output: &mut impl std::io::Write,
) -> std::io::Result<()> {
    use serde_json::{json, Value};
    while let Some(request) = plc_runtime_client::read_frame(input)? {
        let id = request.get("id").and_then(Value::as_u64);
        let reply = match (
            request.get("jsonrpc").and_then(Value::as_str),
            id,
            request.get("method").and_then(Value::as_str),
        ) {
            (Some("2.0"), Some(_), Some(method)) => {
                let params = request.get("params").cloned().unwrap_or(Value::Null);
                let result = engine.lock().unwrap_or_else(|e| e.into_inner()).dispatch(method, params);
                match result {
                    Ok(result) => json!({"jsonrpc":"2.0","id":id,"result":result}),
                    Err(message) => json!({"jsonrpc":"2.0","id":id,"error":{"code":-32000,"message":message}}),
                }
            }
            _ => json!({"jsonrpc":"2.0","id":id,"error":{"code":-32600,"message":"Invalid CNC engine request."}}),
        };
        plc_runtime_client::write_frame(output, &reply)?;
    }
    Ok(())
}

/// The job port: one panel at a time, until `stop`.
pub fn serve(listener: std::net::TcpListener, engine: Shared, stop: Arc<AtomicBool>) -> std::io::Result<()> {
    listener.set_nonblocking(true)?;
    while !stop.load(Ordering::SeqCst) {
        let stream = match listener.accept() {
            Ok((stream, _)) => stream,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
            Err(error) => return Err(error),
        };
        stream.set_nonblocking(false)?;
        let mut stream = stream;
        let timeout = Some(Duration::from_secs(30));
        stream.set_read_timeout(timeout)?;
        stream.set_write_timeout(Some(Duration::from_secs(3)))?;
        stream.set_nodelay(true)?;
        let mut input = std::io::BufReader::new(stream.try_clone()?);
        // A closed or broken session leaves the job and the motion as they are.
        let _ = serve_session(&engine, &mut input, &mut stream);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::job::{Job, Move};
    use crate::protocol::{NetworkClient, RunState};

    /// The program's variables in memory.
    #[derive(Default)]
    pub struct FakePlc {
        pub values: Mutex<std::collections::HashMap<String, IecValue>>,
        pub writes: Mutex<Vec<(String, IecValue)>>,
        pub lost: AtomicBool,
    }

    impl Plc for FakePlc {
        fn value(&self, path: &str) -> Option<IecValue> {
            self.values.lock().unwrap().get(path).cloned()
        }
        fn write(&self, path: &str, value: IecValue) -> Result<(), String> {
            self.values.lock().unwrap().insert(path.into(), value.clone());
            self.writes.lock().unwrap().push((path.into(), value));
            Ok(())
        }
        fn problem(&self) -> Option<String> {
            self.lost.load(Ordering::SeqCst).then(|| "lost".into())
        }
        fn runtime_version(&self) -> Option<String> {
            None
        }
        fn wait_change(&self, timeout: Duration) {
            std::thread::sleep(timeout);
        }
    }

    fn point(path: &str, kind: &str) -> Point {
        Point { path: path.into(), kind: kind.into() }
    }

    fn signals() -> Signals {
        Signals {
            enable: point("Main.Enable", "BOOL"),
            feed_hold: point("Main.Hold", "BOOL"),
            override_percent: point("Main.Override", "INT"),
            state: point("Main.State", "INT"),
            line: point("Main.Line", "DINT"),
            running: point("Main.Running", "BOOL"),
            in_position: point("Main.InPosition", "BOOL"),
            position_x: point("Main.X", "LREAL"),
            ..Signals::default()
        }
    }

    #[test]
    fn the_permits_come_from_the_program_and_fail_safe() {
        let plc = FakePlc::default();
        let signals = signals();
        // Nothing read yet: no contact, no motion.
        let p = permits(&plc, &signals);
        assert!(!p.enable && !p.contact && p.feed_hold);
        plc.values.lock().unwrap().extend([
            ("Main.Enable".to_string(), IecValue::Bool(true)),
            ("Main.Hold".to_string(), IecValue::Bool(false)),
            ("Main.Override".to_string(), IecValue::Int(80)),
        ]);
        assert_eq!(permits(&plc, &signals), Permits { enable: true, feed_hold: false, feed_override: 0.8, contact: true });
        plc.lost.store(true, Ordering::SeqCst);
        assert!(!permits(&plc, &signals).contact);
    }

    #[test]
    fn the_engine_runs_a_job_from_the_port_with_the_programs_permission() {
        let limits = crate::plan::Limits { velocity: [100.; 3], acceleration: [1000.; 3], junction_deviation: 0.02, max_override: 1.2 };
        let engine: Shared = Arc::new(Mutex::new(Engine::new(limits).unwrap()));
        let plc = Arc::new(FakePlc::default());
        plc.values.lock().unwrap().extend([
            ("Main.Enable".to_string(), IecValue::Bool(true)),
            ("Main.Hold".to_string(), IecValue::Bool(false)),
            ("Main.Override".to_string(), IecValue::Int(100)),
        ]);
        let stop = Arc::new(AtomicBool::new(false));
        let reader = plc.clone();
        let signals = signals();
        let read = signals.clone();
        let motion = motion(engine.clone(), Duration::from_millis(2), 0, move || permits(reader.as_ref(), &read), stop.clone()).unwrap();
        let exchange = exchange(engine.clone(), plc.clone(), signals, Duration::from_millis(10), stop.clone()).unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let served = engine.clone();
        let port_stop = stop.clone();
        let port = std::thread::spawn(move || serve(listener, served, port_stop));

        let job = Job::new(
            "Port".into(),
            "G1 X5 F600".into(),
            [[0., 100.]; 3],
            vec![Move { to: [5., 0., 0.], seconds: 0.5, line: 1, dwell: false }],
        )
        .unwrap();
        let mut client = NetworkClient::connect(address).unwrap();
        client.call("cnc.stage", serde_json::to_value(&job).unwrap()).unwrap();
        let revision = serde_json::json!({"revision": job.revision});
        client.call("cnc.start", revision.clone()).unwrap();
        let wait = |what: &dyn Fn() -> bool| {
            let started = Instant::now();
            while !what() {
                assert!(started.elapsed() < Duration::from_secs(10));
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        wait(&|| plc.value("Main.Running") == Some(IecValue::Bool(true)));
        wait(&|| plc.value("Main.State") == Some(IecValue::Int(5)));
        wait(&|| plc.value("Main.X") == Some(IecValue::Lreal(5.)));
        assert_eq!(plc.value("Main.InPosition"), Some(IecValue::Bool(true)));
        let status: crate::protocol::Telemetry =
            serde_json::from_value(client.call("cnc.status", revision.clone()).unwrap()).unwrap();
        assert_eq!(status.state, RunState::Complete);
        // Enable off: the job is not started.
        plc.values.lock().unwrap().insert("Main.Enable".into(), IecValue::Bool(false));
        std::thread::sleep(Duration::from_millis(20));
        let refused = client.call("cnc.start", revision).unwrap_err();
        assert_eq!(refused, "Enable from the PLC is off.");
        stop.store(true, Ordering::SeqCst);
        motion.join().unwrap();
        exchange.join().unwrap();
        drop(client);
        port.join().unwrap().unwrap();
    }
}

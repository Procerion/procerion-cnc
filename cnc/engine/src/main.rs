//! `procerion-cnc-engine`: the CNC engine.
//!
//! - As a service of the runtime (the extension `org.procerion.cnc`): the runtime starts it with
//!   `--config FILE --symbols FILE --data DIR --endpoint URL --username NAME --adapter FILE --ca FILE`
//!   and the login secret in `PROCERION_RUNTIME_PASSWORD`.
//! - `--simulate [--listen ADDRESS]`: without a PLC, for the panel on a PC (Enable is always on).
//! - `--stdio`: without a PLC, the job port on standard input and output (the panel's own
//!   simulation).
use procerion_cnc_engine::config::Config;
use procerion_cnc_engine::engine::Permits;
use procerion_cnc_engine::runner;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const USAGE: &str = "usage: procerion-cnc-engine --simulate [--listen 127.0.0.1:8765] | --stdio | --version | (started by the runtime as a service)";

fn main() {
    if let Err(error) = run() {
        eprintln!("procerion-cnc-engine: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--version") => {
            println!("procerion-cnc-engine {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Some("--simulate") => {
            let mut config = Config::default();
            match &args[1..] {
                [] => {}
                [flag, address] if flag == "--listen" => config.listen = address.clone(),
                _ => return Err(USAGE.into()),
            }
            config.check()?;
            simulate(&config)
        }
        Some("--stdio") => {
            let config = Config::default();
            let engine = Arc::new(Mutex::new(config.engine()?));
            let stop = Arc::new(AtomicBool::new(false));
            runner::motion(engine.clone(), Duration::from_millis(u64::from(config.cycle_ms)), 0, || Permits::FREE, stop)
                .map_err(|e| e.to_string())?;
            runner::serve_session(&engine, &mut std::io::stdin().lock(), &mut std::io::stdout().lock())
                .map_err(|e| e.to_string())
        }
        Some("--help") | Some("-h") => {
            println!("{USAGE}");
            Ok(())
        }
        _ => service(),
    }
}

fn simulate(config: &Config) -> Result<(), String> {
    let engine = Arc::new(Mutex::new(config.engine()?));
    let stop = Arc::new(AtomicBool::new(false));
    runner::motion(engine.clone(), Duration::from_millis(u64::from(config.cycle_ms)), 0, || Permits::FREE, stop.clone())
        .map_err(|e| e.to_string())?;
    let listener = std::net::TcpListener::bind(&config.listen).map_err(|e| format!("{}: {e}", config.listen))?;
    eprintln!("procerion-cnc-engine {}: simulation on {} (no PLC; Enable is always on)", env!("CARGO_PKG_VERSION"), config.listen);
    runner::serve(listener, engine, stop).map_err(|e| e.to_string())
}

fn service() -> Result<(), String> {
    use plc_runtime_client::service::{Arguments, Link, Plc};
    let arguments = Arguments::from_env().map_err(|e| format!("{e}\n{USAGE}"))?;
    let config: Config = arguments.config()?;
    config.check()?;
    if let Some(problem) = config.signals.problems().first() {
        return Err(problem.clone());
    }
    let engine = Arc::new(Mutex::new(config.engine()?));
    let link: Arc<dyn Plc> = Arc::new(Link::start(&arguments, config.interval_ms)?);
    let stop = Arc::new(AtomicBool::new(false));
    let reader = link.clone();
    let signals = config.signals.clone();
    runner::motion(
        engine.clone(),
        Duration::from_millis(u64::from(config.cycle_ms)),
        config.priority,
        move || runner::permits(reader.as_ref(), &signals),
        stop.clone(),
    )
    .map_err(|e| e.to_string())?;
    runner::exchange(engine.clone(), link, config.signals.clone(), Duration::from_millis(u64::from(config.interval_ms)), stop.clone())
        .map_err(|e| e.to_string())?;
    let listener = std::net::TcpListener::bind(&config.listen).map_err(|e| format!("{}: {e}", config.listen))?;
    eprintln!(
        "procerion-cnc-engine {}: job port {}, motion every {} ms",
        env!("CARGO_PKG_VERSION"),
        config.listen,
        config.cycle_ms
    );
    runner::serve(listener, engine, stop).map_err(|e| e.to_string())
}

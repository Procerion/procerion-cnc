//! The panel's side of the CNC engine (`procerion-cnc-engine`, step 2 of the CNC plan): the job
//! format and the job port come from the engine, and the panel's own simulation runs the engine
//! in this process without a PLC (Enable is always on).
pub use procerion_cnc_engine::job::*;
pub use procerion_cnc_engine::protocol::*;

use procerion_cnc_engine::config::Config;
use procerion_cnc_engine::engine::Permits;
use procerion_cnc_engine::runner;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn simulated() -> std::io::Result<(runner::Shared, Arc<AtomicBool>)> {
    let config = Config::default();
    let engine = config.engine().map_err(std::io::Error::other)?;
    let engine = Arc::new(Mutex::new(engine));
    let stop = Arc::new(AtomicBool::new(false));
    runner::motion(
        engine.clone(),
        Duration::from_millis(u64::from(config.cycle_ms)),
        0,
        || Permits::FREE,
        stop.clone(),
    )?;
    Ok((engine, stop))
}

/// The simulation on standard input and output (the panel starts itself with
/// `--cnc-sim-runtime`).
pub fn serve_runtime() -> std::io::Result<()> {
    let (engine, _stop) = simulated()?;
    runner::serve_session(&engine, &mut std::io::stdin().lock(), &mut std::io::stdout().lock())
}

/// The simulation on a loopback address (`--cnc-sim-listen`).
pub fn serve_tcp(address: &str) -> std::io::Result<()> {
    let address = loopback_address(address)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidInput, error))?;
    let listener = std::net::TcpListener::bind(address)?;
    let (engine, stop) = simulated()?;
    runner::serve(listener, engine, stop)
}

//! The CNC engine (step 2 of the CNC plan, 18.12.2026): a process of its own beside the PLC
//! runtime, so a heavy plan or a crash does not touch the machine control, and the runtime's
//! scan is not delayed by the path.
//!
//! - [`job`]: the job the panel stages (the CNC tool's interpretation of the G-code).
//! - [`plan`]: acceleration and look-ahead over the job's moves.
//! - [`engine`]: start, holds, the override and where the machine is along the plan.
//! - [`config`]: the configuration and the program's signals.
//! - [`runner`]: the motion cycle, the exchange with the program and the job port.
//!
//! The runtime keeps the safety: it gives the engine Enable, Feed hold and the feed override,
//! and reads the engine's state, line and position back. The drives come with step 4 (EtherCAT
//! CSP); until then the commanded position is the position.
pub mod config;
pub mod engine;
pub mod job;
pub mod plan;
pub mod protocol;
pub mod runner;

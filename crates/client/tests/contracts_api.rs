//! The shell-facing surface: event fields, command arguments, module/FFI
//! coverage and the snapshot the shells read.

#[path = "argument_coverage.rs"]
mod argument_coverage;
#[path = "event_contract.rs"]
mod event_contract;
#[path = "module_coverage.rs"]
mod module_coverage;
#[path = "rust_shell_contract.rs"]
mod rust_shell_contract;
#[path = "snapshot_coverage.rs"]
mod snapshot_coverage;

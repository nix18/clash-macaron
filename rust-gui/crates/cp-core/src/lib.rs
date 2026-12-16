pub mod controller;
pub mod dirs;
pub mod factory;
pub mod instance;
pub mod ipc;
pub mod manager;
pub mod platform;
pub mod profile;

#[cfg(test)]
mod tests;

pub use controller::{start_core_runtime, CoreHandle, CoreInitOptions, EmergencyExitCleanup};
pub use dirs::{
    backup_corrupted_yaml, load_window_state, resolve_data_dir, save_window_state,
    sync_bundled_geo_files, validate_safe_id,
};
pub use factory::check_and_compile_runtime_config;
pub use instance::{
    acquire_or_handoff, InstanceAcquireOutcome, InstanceHandoffPayload, PrimaryInstanceGuard,
};

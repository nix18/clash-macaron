pub mod controller;
pub mod dirs;
pub mod factory;
pub mod geoip;
pub mod instance;
pub mod ipc;
pub mod manager;
pub mod platform;
pub mod profile;
pub mod updater;

#[cfg(test)]
mod tests;

pub use controller::{start_core_runtime, CoreHandle, CoreInitOptions, EmergencyExitCleanup};
pub use dirs::{
    backup_corrupted_yaml, cores_dir, custom_rules_file_path, load_floating_window_state,
    load_window_state, logs_dir, override_file_path, resolve_data_dir,
    resolve_existing_override_path, save_floating_window_state, save_window_state,
    sync_bundled_geo_files, validate_safe_id, work_dir,
};
pub use factory::check_and_compile_runtime_config;
pub use instance::{
    acquire_or_handoff, InstanceAcquireOutcome, InstanceHandoffPayload, PrimaryInstanceGuard,
};
pub use platform::{
    current_process_private_bytes, current_process_rss_bytes, reset_windows_firewall_for_cores,
    trim_current_process_working_set,
};

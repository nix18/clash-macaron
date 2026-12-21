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
pub mod widget_bridge;

#[cfg(test)]
mod tests;

pub use controller::{start_core_runtime, CoreHandle, CoreInitOptions, EmergencyExitCleanup};
pub use dirs::{
    backup_corrupted_yaml, cores_dir, custom_rules_file_path, desktop_widget_state_path,
    load_desktop_widget_state, load_floating_window_state, load_window_state, logs_dir,
    override_file_path, resolve_data_dir, resolve_existing_override_path,
    save_desktop_widget_state, save_floating_window_state, save_window_state,
    sync_bundled_geo_files, validate_safe_id, widget_snapshot_path, work_dir,
};
pub use factory::check_and_compile_runtime_config;
pub use instance::{
    acquire_or_handoff, InstanceAcquireOutcome, InstanceHandoffPayload, PrimaryInstanceGuard,
};
pub use platform::{
    current_process_private_bytes, current_process_rss_bytes, process_private_bytes,
    reset_windows_firewall_for_cores, trim_current_process_working_set,
};

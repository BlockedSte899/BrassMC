#[cfg(target_os = "linux")]
pub(crate) mod backups;
pub mod config;
pub mod core_change;
pub mod display_name;
pub mod export;
pub mod files;
pub mod installers;
pub mod java;
pub mod jvm;
pub mod manager;
pub mod metrics;
pub mod mod_icons;
pub mod mods;
pub mod players;
pub mod process;
pub mod properties;
// Only exercised by synthetic tests until registry and admission are wired.
#[cfg(all(test, target_os = "linux"))]
mod restore_hold;
pub mod runtime;
pub mod velocity;
#[cfg(any(target_os = "linux", windows))]
pub mod version_intent;
pub mod world_config;
pub mod worlds;

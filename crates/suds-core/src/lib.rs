//! The workstation model, the filesystem inspection, and the reversible
//! operations that the Suds command-line interface and desktop application
//! share.
//!
//! The command line and the desktop application in this workspace call
//! this crate. Its programming interface carries no stability promise
//! beyond the workspace.

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
compile_error!("Suds supports macOS and Linux only.");

/// Writes `label` for an enum whose JSON names each variant in snake case.
/// Each enum lists its names once, and the one definition of the match
/// serves every such enum.
macro_rules! labels {
    ($kind:ident { $($variant:ident => $label:literal,)+ }) => {
        impl $kind {
            /// The variant as the JSON names it.
            pub fn label(self) -> &'static str {
                match self {
                    $($kind::$variant => $label,)+
                }
            }
        }
    };
}

mod ahead;
pub mod arena;
pub mod bench;
pub mod budget;
#[cfg(target_os = "macos")]
mod bulk_macos;
mod clones;
mod contribution;
pub mod coordination;
pub mod development;
pub mod go_cache;
pub mod helper;
pub mod inspection;
pub mod installed;
pub mod maintain;
pub mod model;
pub mod mounts;
pub mod organize;
pub mod platform;
pub mod pressure;
pub mod quota;
pub mod reclaim;
pub mod registry;
pub mod roots;
pub mod scan;
pub mod schedule;
pub mod seed;
pub mod state;
pub mod stores;
pub mod timestamp;

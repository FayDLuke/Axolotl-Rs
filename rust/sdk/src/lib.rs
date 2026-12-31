//! Native API v1. Only plain C-layout values cross the library boundary.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Counts {
    pub players: i64,
    pub max_players: i64,
}

pub type QueryHook = extern "C" fn(Counts) -> Counts;

/// Export the versioned query hook from a cdylib. A panic leaves the event unchanged.
#[macro_export]
macro_rules! query_plugin {
    ($handler:path) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn axolotl_query_v1(info: $crate::Counts) -> $crate::Counts {
            std::panic::catch_unwind(|| $handler(info)).unwrap_or(info)
        }
    };
}

mod player;
pub use player::*;

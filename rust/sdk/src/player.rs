//! Player events for trusted, synchronous native plugins. Sessions may call
//! the same plugin concurrently. The host owns both buffers for one call.
use serde::{Deserialize, Serialize};
pub use serde_json::{json, Value};

#[derive(Debug, Serialize, Deserialize)]
pub struct PlayerEvent {
    pub name: String,
    pub uuid: String,
    pub actor: u32,
    pub event: Event,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Event {
    Join,
    Quit,
    Chat {
        message: String,
        cancelled: bool,
    },
    /// Only the plugin that sent this form receives its response.
    /// Closing the form or a busy client produces null.
    FormResponse {
        tag: String,
        data: Value,
    },
}

#[derive(Debug, Serialize, Deserialize, PartialEq)]
pub enum Action {
    Message(String),
    SendForm { tag: String, form: Value },
    CloseForms,
    CancelChat,
    SetChat(String),
}

pub const MAX_PLAYER_OUTPUT: usize = 64 * 1024;
pub type PlayerHook = unsafe extern "C" fn(*const u8, usize, *mut u8, usize) -> usize;

/// # Safety
/// Input and output must be non-overlapping live buffers of the given lengths.
/// Output must be writable for the duration of the call.
#[doc(hidden)]
pub unsafe fn dispatch_player(
    input: *const u8,
    len: usize,
    output: *mut u8,
    capacity: usize,
    handler: fn(PlayerEvent) -> Vec<Action>,
) -> usize {
    if input.is_null() || output.is_null() {
        return 0;
    }
    std::panic::catch_unwind(|| {
        // SAFETY: caller guarantees input remains readable during deserialization.
        let Ok(event) = serde_json::from_slice(unsafe { std::slice::from_raw_parts(input, len) })
        else {
            return 0;
        };
        let actions = handler(event);
        if actions.is_empty() {
            return 0;
        }
        let Ok(data) = serde_json::to_vec(&actions) else {
            return 0;
        };
        if data.len() > capacity.min(MAX_PLAYER_OUTPUT) {
            return 0;
        }
        // SAFETY: size checked, memory belongs to the host, no pointers retained.
        unsafe {
            std::ptr::copy_nonoverlapping(data.as_ptr(), output, data.len());
        }
        data.len()
    })
    .unwrap_or(0)
}

/// Export a handler taking PlayerEvent and returning Vec<Action>.
#[macro_export]
macro_rules! player_plugin {
    ($handler:path) => {
        /// # Safety
        /// Caller supplies distinct, valid input and output buffers.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn axolotl_player_v1(
            input: *const u8,
            len: usize,
            output: *mut u8,
            capacity: usize,
        ) -> usize {
            unsafe { $crate::dispatch_player(input, len, output, capacity, $handler) }
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn callback_returns_only_complete_replies() {
        let event = PlayerEvent {
            name: "Tester".into(),
            uuid: "test".into(),
            actor: 3,
            event: Event::Join,
        };
        let input = serde_json::to_vec(&event).unwrap();
        let mut out = [0x5a; 256];
        // SAFETY: both arrays stay live, distinct and within their actual lengths.
        unsafe {
            assert_eq!(
                dispatch_player(input.as_ptr(), input.len(), out.as_mut_ptr(), 2, |_| vec![
                    Action::CloseForms
                ]),
                0
            );
            assert_eq!(
                dispatch_player(
                    input.as_ptr(),
                    input.len(),
                    out.as_mut_ptr(),
                    out.len(),
                    |_| panic!("listener")
                ),
                0
            );
            assert_eq!(out, [0x5a; 256]);
            let n = dispatch_player(
                input.as_ptr(),
                input.len(),
                out.as_mut_ptr(),
                out.len(),
                |ctx| vec![Action::Message(ctx.name)],
            );
            assert_eq!(
                serde_json::from_slice::<Vec<Action>>(&out[..n]).unwrap(),
                [Action::Message("Tester".into())]
            );
        }
    }
}

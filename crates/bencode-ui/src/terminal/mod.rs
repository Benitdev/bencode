mod colors;
#[cfg(not(target_family = "wasm"))]
mod frame;
#[cfg(not(target_family = "wasm"))]
mod input;
#[cfg(not(target_family = "wasm"))]
mod keys;
mod links;
#[cfg(not(target_family = "wasm"))]
mod paint;
#[cfg(not(target_family = "wasm"))]
mod pty;
#[cfg(not(target_family = "wasm"))]
mod search;
#[cfg(not(target_family = "wasm"))]
mod view;

#[cfg(not(target_family = "wasm"))]
pub use input::CONTEXT as KEY_CONTEXT;
#[cfg(not(target_family = "wasm"))]
pub(crate) use input::bind_keys;
pub use links::{Target, links};
pub use pty::{Launch, Remote, RemoteInput, RemoteOutput};
#[cfg(not(target_family = "wasm"))]
pub use view::{Terminal, TerminalEvent};

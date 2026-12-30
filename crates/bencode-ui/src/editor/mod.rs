mod buffer;
mod file;
mod highlight;
mod keys;
mod lexer;
mod syntax;

pub use file::{EditorEvent, FileEditor, InlayHint, Selection};
pub(crate) use highlight::init as init_languages;
pub use highlight::source_highlights;
pub(crate) use keys::bind_keys;

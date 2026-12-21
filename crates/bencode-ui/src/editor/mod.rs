mod file;
pub use file::FileEditor;
mod anchors;
mod buffer;
mod cursor;
mod decor;
mod edit;
mod gutter;
mod ime;
mod keys;
mod layout;
mod line;
mod measure;
mod moves;
mod pan;
mod prose;
mod row;
mod state;
mod syntax;
#[cfg(test)]
mod tests;
mod view;
mod writing;

pub use buffer::Buffer;
pub use cursor::Selection;
pub use decor::{InlayHint, ReadOnlyBanner};
pub(crate) use keys::bind_keys;
pub use state::{CodeEditor, CursorShape, EditorEvent, LineNumbers};

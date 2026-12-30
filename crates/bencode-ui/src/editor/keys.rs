use gpui::{App, actions};

use crate::key_binding;

actions!(bencode_editor, [SelectNext, ToggleComment, Fold, Unfold]);

/// The file editor's own keys, over those Kit's editor binds. `init` calls it.
pub(crate) fn bind_keys(cx: &mut App) {
    let file = Some("BenCodeFile");
    cx.bind_keys([
        key_binding("secondary-d", SelectNext, file, cx),
        key_binding("secondary-/", ToggleComment, file, cx),
        key_binding("secondary-alt-[", Fold, file, cx),
        key_binding("secondary-alt-]", Unfold, file, cx),
    ]);
}

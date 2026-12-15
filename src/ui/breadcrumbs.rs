//! Compact paths for the editor, history and remote browser.
use gpui::component::breadcrumb::{Breadcrumb, BreadcrumbItem};
use gpui::{InteractiveElement, IntoElement, ParentElement, Styled, div, prelude::*};

pub(super) fn file_path(id: &'static str, path: String) -> impl IntoElement {
    let parts = ancestors(&path)
        .into_iter()
        .map(|(name, _)| name.to_owned())
        .collect::<Vec<_>>();
    div()
        .id((gpui::ElementId::from(id), "path"))
        .min_w_0()
        .flex_1()
        .h(crate::ui::scale::px(22.))
        .overflow_hidden()
        .tooltip(bencode_ui::primitives::Tooltip::text(path))
        .child(gpui::container_query(move |size, _, _| {
            let start = first_visible(&parts, crate::ui::scale::logical(size.width));
            div().size_full().flex().items_center().child(
                Breadcrumb::new()
                    .id(id)
                    .min_w_0()
                    .overflow_hidden()
                    .text_size(crate::ui::tokens::Text::Sm.px())
                    .children(
                        parts
                            .into_iter()
                            .skip(start)
                            .map(|name| BreadcrumbItem::new(name).min_w_0().truncate()),
                    ),
            )
        }))
}

// Budget for the filename first, then add parents with their separators.
// Only the filename may be truncated when space is tight.
fn first_visible(parts: &[String], mut width: f32) -> usize {
    let mut start = parts.len();
    for name in parts.iter().rev() {
        width -= name.chars().count() as f32 * 7.;
        if start < parts.len() {
            width -= 24.;
            if width < 0. {
                break;
            }
        }
        start -= 1;
    }
    start
}

/// Show the root and up to three trailing directories. The ellipsis
/// navigates to the nearest hidden ancestor.
pub(super) fn ancestors(path: &str) -> Vec<(&str, &str)> {
    let mut tail = Vec::new();
    let mut rest = path.trim_end_matches('/');
    while !rest.is_empty() && tail.len() < 3 {
        let (parent, name) = rest.rsplit_once('/').unwrap_or(("", rest));
        tail.push((name, rest));
        rest = parent.trim_end_matches('/');
    }
    if !rest.is_empty() {
        tail.push(("…", rest));
    }
    if path.starts_with('/') {
        tail.push(("/", "/"));
    }
    tail.reverse();
    tail
}

#[cfg(test)]
mod tests {
    use super::{ancestors, first_visible};

    #[test]
    fn narrow_paths_keep_the_filename() {
        let parts = ["payments", "checkout", "summary.rs"].map(String::from);
        assert_eq!(first_visible(&parts, 40.), 2);
        assert_eq!(first_visible(&parts, 160.), 1);
        assert_eq!(first_visible(&parts, 300.), 0);
        assert_eq!(first_visible(&[], 0.), 0);
    }

    #[test]
    fn breadcrumbs_keep_exact_remote_targets() {
        assert_eq!(ancestors("/"), [("/", "/")]);
        assert_eq!(ancestors("/a/b/"), [("/", "/"), ("a", "/a"), ("b", "/a/b")]);
        assert_eq!(
            ancestors("/a/b/c/d/e"),
            [
                ("/", "/"),
                ("…", "/a/b"),
                ("c", "/a/b/c"),
                ("d", "/a/b/c/d"),
                ("e", "/a/b/c/d/e")
            ]
        );
        assert_eq!(
            ancestors("Dự án/src"),
            [("Dự án", "Dự án"), ("src", "Dự án/src")]
        );
    }
}

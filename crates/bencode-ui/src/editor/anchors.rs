use std::ops::Range;

use super::state::Marks;

/// Where `offset` lands after `edits`, sorted and apart, each a replaced range and the length written; none when an edit replaced it.
fn moved(offset: usize, edits: &[(Range<usize>, usize)]) -> Option<usize> {
    let mut at = offset as isize;
    for (range, written) in edits {
        if offset <= range.start {
            break;
        }
        if offset < range.end {
            return None;
        }
        at += *written as isize - range.len() as isize;
    }
    Some(at as usize)
}

/// Carries the owner's offsets through an edit of the text, dropping what it replaced.
pub(crate) fn shift(marks: &mut Marks, edits: &[(Range<usize>, usize)]) {
    marks.hints.retain_mut(|hint| {
        moved(hint.offset, edits)
            .map(|at| hint.offset = at)
            .is_some()
    });
}

/// Drops the owner's offsets when the whole text changes; they named the old one.
pub(crate) fn clear(marks: &mut Marks) {
    marks.hints.clear();
}

#[cfg(test)]
mod tests {
    use super::moved;

    #[test]
    fn offsets_shift_across_edits_and_drop_when_replaced() {
        let edits = [(2..4, 1), (6..6, 3)];
        assert_eq!(moved(3, &edits), None, "inside replaced range");
        assert_eq!(moved(4, &edits), Some(3), "just past a replace");
        assert_eq!(moved(6, &edits), Some(5), "at insertion stays before");
        assert_eq!(moved(7, &edits), Some(9), "past both edits");
        assert_eq!(moved(1, &edits), Some(1));
    }
}

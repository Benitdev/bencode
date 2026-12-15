//! The candidates for one name when Go to Definition finds several: bencode-ui's
//! `SearchPalette`, grouped by file in rank order, each its declaring line
//! and line number; typing narrows them, Enter opens the first.

use bencode_ui::forms::Choice;
use bencode_ui::navigation::SearchPalette;
use gpui::{AnyElement, Context, IntoElement, SharedString};

use crate::app::BenCodeApp;

impl BenCodeApp {
    pub(crate) fn render_definition_picker(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let picker = self.definition.picker.as_ref()?;
        let items = picker.items.clone();
        let search = move |query: &str| {
            let query = query.to_lowercase();
            let mut groups: Vec<(SharedString, Vec<Choice>)> = Vec::new();
            let mut positions = std::collections::HashMap::new();
            for (ix, item) in items.iter().enumerate() {
                let (file, preview, line) = (&item.relative, &item.preview, item.line);
                let fits = query.is_empty()
                    || file.to_lowercase().contains(&query)
                    || preview.to_lowercase().contains(&query);
                if !fits {
                    continue;
                }
                let choice = Choice::new(ix.to_string(), preview.clone()).note(format!("{line}"));
                let position = positions.entry(file.as_str()).or_insert_with(|| {
                    groups.push((file.clone().into(), Vec::new()));
                    groups.len() - 1
                });
                groups[*position].1.push(choice);
            }
            groups
        };
        let (close, open) = (cx.entity().downgrade(), cx.entity().downgrade());
        Some(
            SearchPalette::new(
                SharedString::from(format!("definition-picker-{}", picker.name)),
                search,
                move |_, cx| {
                    if let Err(err) = close.update(cx, |this, cx| this.close_definition_picker(cx))
                    {
                        log::debug!("definition picker closed after app drop: {err:#}");
                    }
                },
            )
            .on_open(move |value, window, cx| {
                let opened = open.update(cx, |this, cx| {
                    let Some(picker) = this.definition.picker.take() else {
                        return;
                    };
                    let picked = value
                        .parse::<usize>()
                        .ok()
                        .and_then(|ix| picker.items.get(ix));
                    if let Some(found) = picked {
                        this.open_definition(&picker.root, found, window, cx);
                    }
                    cx.notify();
                });
                if let Err(err) = opened {
                    log::debug!("definition picked after app drop: {err:#}");
                }
            })
            .into_any_element(),
        )
    }
}

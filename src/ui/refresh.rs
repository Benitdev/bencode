//! Feedback shared by refresh controls, including reads that finish before
//! the next frame. The result lands as soon as it is ready.

use std::time::{Duration, Instant};

use bencode_ui::buttons::{Button, IconButton};
use bencode_ui::primitives::IconName;
use bencode_ui::theme::ControlSize;
use gpui::{App, ClickEvent, Context, ElementId, SharedString, Window};

use crate::app::BenCodeApp;
use crate::ui::{region::Region, spinner};

const FEEDBACK_TIME: Duration = Duration::from_millis(320);

pub(crate) struct RefreshControl<'a> {
    id: ElementId,
    region: Option<Region>,
    pending: bool,
    active: bool,
    cx: &'a Context<'a, BenCodeApp>,
}

impl BenCodeApp {
    pub(crate) fn refresh_control<'a>(
        &self,
        id: impl Into<ElementId>,
        region: impl Into<Option<Region>>,
        pending: bool,
        cx: &'a Context<'a, Self>,
    ) -> RefreshControl<'a> {
        let id = id.into();
        RefreshControl {
            pending,
            active: pending || self.refresh_feedback.contains_key(&id),
            id,
            region: region.into(),
            cx,
        }
    }

    fn redraw_refresh(&self, region: Option<Region>, cx: &mut gpui::App) {
        if let Some(region) = region {
            self.redraw_regions(&[region], cx);
        } else {
            // Settings is drawn by the shell beside the mark layer.
            self.step_marks(cx);
        }
    }

    fn show_refresh_feedback(
        &mut self,
        id: ElementId,
        region: Option<Region>,
        cx: &mut Context<Self>,
    ) {
        let started = Instant::now();
        self.refresh_feedback.insert(id.clone(), started);
        self.redraw_refresh(region, cx);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(FEEDBACK_TIME).await;
            let expired = this.update(cx, |app, cx| {
                if app.refresh_feedback.get(&id) == Some(&started) {
                    app.refresh_feedback.remove(&id);
                    app.redraw_refresh(region, cx);
                }
            });
            if let Err(err) = expired {
                log::debug!("refresh feedback expired after app drop: {err:#}");
            }
        })
        .detach();
    }
}

impl<'a> RefreshControl<'a> {
    fn on_click<F>(
        self,
        action: F,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static + use<'a, F>
    where
        F: Fn(&mut BenCodeApp, &ClickEvent, &mut Window, &mut Context<BenCodeApp>) + 'static,
    {
        let (id, region) = (self.id, self.region);
        self.cx.listener(move |app, event, window, cx| {
            app.show_refresh_feedback(id.clone(), region, cx);
            action(app, event, window, cx);
        })
    }

    pub(crate) fn icon(
        self,
        tip: impl Into<SharedString>,
        action: impl Fn(&mut BenCodeApp, &ClickEvent, &mut Window, &mut Context<BenCodeApp>) + 'static,
    ) -> IconButton {
        IconButton::new(self.id.clone(), IconName::RefreshCw)
            .size(ControlSize::Sm)
            .disabled(self.pending)
            .tooltip(tip)
            .loading_with(self.active, spinner::loading_icon)
            .on_click(self.on_click(action))
    }

    pub(crate) fn button(
        self,
        label: impl Into<SharedString>,
        action: impl Fn(&mut BenCodeApp, &ClickEvent, &mut Window, &mut Context<BenCodeApp>) + 'static,
    ) -> Button {
        Button::new(self.id.clone(), label)
            .size(ControlSize::Sm)
            .loading_with(self.active, spinner::loading_icon)
            .on_click(self.on_click(action))
    }
}

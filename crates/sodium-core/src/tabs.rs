//! Tabs, stable focus and session caps (R5–R8, R65–R67, R82).

use sodium_proto::{CellMetrics, PaneResizeDirection, PaneSwapDirection};

use crate::layout::{
    Axis, Layout, LayoutError, LayoutGeometry, Rect, floating_rects, focus_after_close, next_leaf,
    tab_geometry,
};

pub const MAX_TABS: usize = 32;
pub const MAX_PANES_PER_SESSION: usize = 64;

/// A tab's pane layout and remembered focused pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tab {
    layout: Layout,
    focused: u32,
    floating: Option<u32>,
    zoomed: Option<u32>,
    title: String,
    auto_title: String,
}

impl Tab {
    pub fn new(pane_id: u32) -> Self {
        Self {
            layout: Layout::leaf(pane_id),
            focused: pane_id,
            floating: None,
            zoomed: None,
            title: String::new(),
            auto_title: String::new(),
        }
    }

    /// Explicit title set by rename; empty when the tab uses its automatic title.
    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn set_title(&mut self, title: String) {
        self.title = title;
    }

    /// Title shown for this tab: explicit rename wins, else the automatic pane title.
    pub fn effective_title(&self) -> &str {
        if self.title.is_empty() {
            &self.auto_title
        } else {
            &self.title
        }
    }

    pub fn set_auto_title(&mut self, title: String) -> bool {
        if self.auto_title == title {
            return false;
        }
        self.auto_title = title;
        true
    }

    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    pub fn focused_pane_id(&self) -> u32 {
        self.focused
    }

    pub fn floating_pane_id(&self) -> Option<u32> {
        self.floating
    }

    pub fn zoomed_pane_id(&self) -> Option<u32> {
        self.zoomed
    }

    /// Pane ids in depth-first layout order, with a floating pane last.
    pub fn pane_ids(&self) -> Vec<u32> {
        let mut ids = self.layout.leaves();
        if let Some(floating) = self.floating {
            ids.push(floating);
        }
        ids
    }

    pub fn contains_pane(&self, pane_id: u32) -> bool {
        self.layout.contains_pane(pane_id) || self.floating == Some(pane_id)
    }

    pub fn focus(&mut self, pane_id: u32) -> bool {
        if !self.contains_pane(pane_id) {
            return false;
        }
        self.focused = pane_id;
        if self.zoomed != Some(pane_id) {
            self.zoomed = None;
        }
        true
    }

    /// Cycle focus through the tab's panes, wrapping (R67).
    pub fn next_pane(&mut self) -> u32 {
        let panes = self.pane_ids();
        if let Some(next) = next_leaf(&panes, self.focused) {
            self.focus(next);
        }
        self.focused
    }

    pub fn geometry(&self, area: Rect) -> LayoutGeometry {
        tab_geometry(&self.layout, area, self.floating, self.zoomed)
    }

    /// Outer and inner rectangles of the visible floating pane, if any.
    pub fn floating_rects(&self, area: Rect) -> Option<(Rect, Rect)> {
        if self.zoomed.is_some() {
            return None;
        }
        self.floating.and_then(|_| floating_rects(area))
    }

    /// Toggle zoom on `pane_id`; true when the pane is now zoomed.
    pub fn toggle_zoom(&mut self, pane_id: u32) -> Result<bool, LayoutError> {
        if !self.contains_pane(pane_id) {
            return Err(LayoutError::PaneNotFound(pane_id));
        }
        if self.zoomed == Some(pane_id) {
            self.zoomed = None;
            Ok(false)
        } else {
            self.zoomed = Some(pane_id);
            self.focused = pane_id;
            Ok(true)
        }
    }

    /// Resize the nearest matching border of a tiled pane.
    pub fn resize_pane(
        &mut self,
        pane_id: u32,
        direction: PaneResizeDirection,
        cells: u16,
        area: Rect,
    ) -> Result<bool, LayoutError> {
        if self.floating == Some(pane_id) {
            return Err(LayoutError::FloatingResize);
        }
        if !self.layout.contains_pane(pane_id) {
            return Err(LayoutError::PaneNotFound(pane_id));
        }
        self.layout.resize_pane(pane_id, direction, cells, area)
    }

    /// Swap a tiled pane with its previous (`Up`) or next (`Down`) layout leaf, wrapping.
    pub fn swap_pane(
        &mut self,
        pane_id: u32,
        direction: PaneSwapDirection,
    ) -> Result<bool, LayoutError> {
        if self.floating == Some(pane_id) {
            return Err(LayoutError::FloatingSwap);
        }
        let leaves = self.layout.leaves();
        let Some(index) = leaves.iter().position(|id| *id == pane_id) else {
            return Err(LayoutError::PaneNotFound(pane_id));
        };
        if leaves.len() < 2 {
            return Ok(false);
        }
        let other_index = match direction {
            PaneSwapDirection::Up => {
                if index == 0 {
                    leaves.len() - 1
                } else {
                    index - 1
                }
            }
            PaneSwapDirection::Down => (index + 1) % leaves.len(),
        };
        let other = leaves[other_index];
        Ok(self.layout.swap_panes(pane_id, other))
    }

    /// Inner rectangle a new floating pane would occupy; checks room and the one-per-tab cap.
    pub fn planned_floating_rect(&self, area: Rect) -> Result<Rect, LayoutError> {
        if self.floating.is_some() {
            return Err(LayoutError::FloatingPaneExists);
        }
        floating_rects(area)
            .map(|(_, inner)| inner)
            .ok_or(LayoutError::NoRoomFloating)
    }

    /// Add a floating pane above the tiled layout and focus it.
    pub fn add_floating_pane(&mut self, pane_id: u32, area: Rect) -> Result<Rect, LayoutError> {
        if self.contains_pane(pane_id) {
            return Err(LayoutError::DuplicatePane(pane_id));
        }
        let inner = self.planned_floating_rect(area)?;
        // shortcut: single centered floating pane, upgrade if arbitrary geometry is requested.
        self.floating = Some(pane_id);
        self.focused = pane_id;
        self.zoomed = None;
        Ok(inner)
    }

    /// Check whether splitting the focused pane fits and report the new pane rectangle.
    pub fn split_preview(&self, new_pane: u32, area: Rect) -> Result<(Axis, Rect), LayoutError> {
        self.split_preview_with_cell_size(new_pane, area, 1, 1)
    }

    /// Like [`Tab::split_preview`] using the client's visual cell dimensions.
    pub fn split_preview_with_cell_size(
        &self,
        new_pane: u32,
        area: Rect,
        cell_w_px: u16,
        cell_h_px: u16,
    ) -> Result<(Axis, Rect), LayoutError> {
        self.split_preview_with_cell_metrics(
            new_pane,
            area,
            CellMetrics::from_px(cell_w_px, cell_h_px),
        )
    }

    /// Like [`Tab::split_preview`] using subpixel client cell metrics.
    pub fn split_preview_with_cell_metrics(
        &self,
        new_pane: u32,
        area: Rect,
        cell_metrics: CellMetrics,
    ) -> Result<(Axis, Rect), LayoutError> {
        if self.floating == Some(self.focused) {
            return Err(LayoutError::FloatingPane(self.focused));
        }
        let mut preview = self.layout.clone();
        preview.split_focused_with_cell_metrics(self.focused, new_pane, area, cell_metrics)
    }

    /// Split the focused pane and focus the new pane (R66).
    pub fn add_pane(&mut self, new_pane: u32, area: Rect) -> Result<Rect, LayoutError> {
        self.add_pane_with_cell_size(new_pane, area, 1, 1)
    }

    /// Like [`Tab::add_pane`] using the client's visual cell dimensions.
    pub fn add_pane_with_cell_size(
        &mut self,
        new_pane: u32,
        area: Rect,
        cell_w_px: u16,
        cell_h_px: u16,
    ) -> Result<Rect, LayoutError> {
        self.add_pane_with_cell_metrics(new_pane, area, CellMetrics::from_px(cell_w_px, cell_h_px))
    }

    /// Like [`Tab::add_pane`] using subpixel client cell metrics.
    pub fn add_pane_with_cell_metrics(
        &mut self,
        new_pane: u32,
        area: Rect,
        cell_metrics: CellMetrics,
    ) -> Result<Rect, LayoutError> {
        if self.floating == Some(self.focused) {
            return Err(LayoutError::FloatingPane(self.focused));
        }
        let (_, rect) = self.layout.split_focused_with_cell_metrics(
            self.focused,
            new_pane,
            area,
            cell_metrics,
        )?;
        self.zoomed = None;
        self.focused = new_pane;
        Ok(rect)
    }

    /// Close a pane, collapsing its sibling and focusing the previous leaf or first.
    ///
    /// Returns `Ok(None)` when the last pane of the tab was removed.
    pub fn close_pane(&mut self, pane_id: u32) -> Result<Option<u32>, LayoutError> {
        if !self.contains_pane(pane_id) {
            return Err(LayoutError::PaneNotFound(pane_id));
        }
        if self.floating == Some(pane_id) {
            let before = self.pane_ids();
            self.floating = None;
            if self.zoomed == Some(pane_id) {
                self.zoomed = None;
            }
            if self.focused == pane_id {
                let after = self.layout.leaves();
                self.focused = focus_after_close(&before, pane_id, &after)
                    .ok_or(LayoutError::PaneNotFound(pane_id))?;
            }
            return Ok(Some(self.focused));
        }
        let before = self.layout.leaves();
        if before.len() == 1 {
            if let Some(floating) = self.floating {
                self.layout = Layout::leaf(floating);
                self.floating = None;
                self.zoomed = None;
                self.focused = floating;
                return Ok(Some(floating));
            }
            self.zoomed = None;
            return Ok(None);
        }
        self.layout.remove_leaf(pane_id)?;
        let after = self.layout.leaves();
        if self.floating != Some(self.focused) {
            let new_focus = focus_after_close(&before, pane_id, &after)
                .ok_or(LayoutError::PaneNotFound(pane_id))?;
            self.focused = new_focus;
        }
        if self.zoomed.is_some_and(|zoomed| zoomed != self.focused) {
            self.zoomed = None;
        }
        Ok(Some(self.focused))
    }
}

/// Whether another tab fits under the session cap.
pub fn check_tab_limit(tab_count: usize) -> Result<(), usize> {
    if tab_count >= MAX_TABS {
        Err(MAX_TABS)
    } else {
        Ok(())
    }
}

/// Whether another pane fits under the session cap.
pub fn check_pane_limit(pane_count: usize) -> Result<(), usize> {
    if pane_count >= MAX_PANES_PER_SESSION {
        Err(MAX_PANES_PER_SESSION)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{Divider, DividerOrientation, PaneRect};

    #[test]
    fn layout_tab_focus_cycles_in_depth_first_order_wrapping() {
        let area = Rect::new(0, 0, 60, 20);
        let mut tab = Tab::new(1);
        assert_eq!(tab.focused_pane_id(), 1);
        let rect = tab.add_pane(2, area).expect("pane 2");
        assert_eq!(rect, Rect::new(30, 0, 30, 20));
        assert_eq!(tab.focused_pane_id(), 2);
        assert!(tab.focus(1));
        assert!(!tab.focus(99));
        assert_eq!(tab.focused_pane_id(), 1);
        assert_eq!(tab.pane_ids(), vec![1, 2]);
        assert_eq!(tab.next_pane(), 2);
        assert_eq!(tab.next_pane(), 1);

        let rect = tab.add_pane(3, area).expect("pane 3");
        assert_eq!(rect, Rect::new(15, 0, 14, 20));
        assert_eq!(tab.focused_pane_id(), 3);
        assert_eq!(tab.pane_ids(), vec![1, 3, 2]);
        assert_eq!(tab.next_pane(), 2);
        assert_eq!(tab.next_pane(), 1);
        assert_eq!(tab.next_pane(), 3);
    }

    #[test]
    fn layout_tab_add_pane_uses_focused_rect_and_failure_keeps_state() {
        let area = Rect::new(0, 0, 21, 10);
        let mut tab = Tab::new(1);
        let rect = tab.add_pane(2, area).expect("split");
        assert_eq!(rect, Rect::new(11, 0, 10, 10));
        assert_eq!(tab.focused_pane_id(), 2);
        // Pane 2 is 10x10 -> left/right split with 4 and 5 wide children.
        let rect = tab.add_pane(3, area).expect("split pane 2");
        assert_eq!(rect, Rect::new(16, 0, 5, 10));
        assert_eq!(tab.pane_ids(), vec![1, 2, 3]);

        let tiny_area = Rect::new(0, 0, 2, 2);
        let mut tiny = Tab::new(7);
        let before = tiny.clone();
        assert_eq!(tiny.split_preview(8, tiny_area), Err(LayoutError::NoRoom));
        assert_eq!(tiny.add_pane(8, tiny_area), Err(LayoutError::NoRoom));
        assert_eq!(tiny, before);
        assert_eq!(tiny.focused_pane_id(), 7);
    }

    #[test]
    fn layout_tab_close_pane_collapses_and_focuses_previous() {
        let area = Rect::new(0, 0, 60, 10);
        let mut tab = Tab::new(1);
        tab.add_pane(2, area).expect("2");
        tab.add_pane(3, area).expect("3");
        assert_eq!(tab.pane_ids(), vec![1, 2, 3]);
        assert_eq!(tab.focused_pane_id(), 3);

        let focus = tab.close_pane(2).expect("close 2");
        assert_eq!(focus, Some(1));
        assert_eq!(tab.focused_pane_id(), 1);
        assert_eq!(tab.pane_ids(), vec![1, 3]);
        let geometry = tab.geometry(area);
        assert_eq!(
            geometry.panes,
            vec![
                PaneRect {
                    pane_id: 1,
                    rect: Rect::new(0, 0, 29, 10)
                },
                PaneRect {
                    pane_id: 3,
                    rect: Rect::new(30, 0, 30, 10)
                },
            ]
        );
        assert_eq!(
            geometry.dividers,
            vec![Divider {
                rect: Rect::new(29, 0, 1, 10),
                orientation: DividerOrientation::Vertical,
            }]
        );

        let focus = tab.close_pane(1).expect("close 1");
        assert_eq!(focus, Some(3));
        assert_eq!(tab.pane_ids(), vec![3]);
        let geometry = tab.geometry(area);
        assert_eq!(
            geometry.panes,
            vec![PaneRect {
                pane_id: 3,
                rect: area
            }]
        );
        assert!(geometry.dividers.is_empty());

        assert_eq!(tab.close_pane(3), Ok(None));
        assert_eq!(tab.close_pane(99), Err(LayoutError::PaneNotFound(99)));
    }

    #[test]
    fn layout_tab_close_first_pane_focuses_first_remaining() {
        let area = Rect::new(0, 0, 40, 20);
        let mut tab = Tab::new(10);
        tab.add_pane(11, area).expect("11");
        let focus = tab.close_pane(10).expect("close first");
        assert_eq!(focus, Some(11));
        assert_eq!(tab.focused_pane_id(), 11);
        assert_eq!(tab.pane_ids(), vec![11]);
    }

    #[test]
    fn layout_tab_close_focuses_previous_leaf() {
        let area = Rect::new(0, 0, 60, 20);
        let mut tab = Tab::new(1);
        tab.add_pane(2, area).expect("2");
        // Split pane 2 into 2 and 3; leaves [1,2,3].
        tab.add_pane(3, area).expect("3");
        let focus = tab.close_pane(3).expect("close 3");
        assert_eq!(focus, Some(2));
        assert_eq!(tab.focused_pane_id(), 2);
        assert_eq!(tab.pane_ids(), vec![1, 2]);
    }

    #[test]
    fn layout_tab_zoom_fills_and_clears_on_focus_split_and_close() {
        let area = Rect::new(0, 0, 60, 20);
        let mut tab = Tab::new(1);
        tab.add_pane(2, area).expect("pane 2");
        assert_eq!(tab.geometry(area).pane(2), Some(Rect::new(30, 0, 30, 20)));
        assert_eq!(tab.toggle_zoom(2), Ok(true));
        assert_eq!(tab.focused_pane_id(), 2);
        assert_eq!(tab.geometry(area).pane(2), Some(area));
        assert!(tab.geometry(area).dividers.is_empty());
        // Resize while zoomed keeps the full content rect.
        assert_eq!(
            tab.geometry(Rect::new(0, 0, 80, 24)).pane(2),
            Some(Rect::new(0, 0, 80, 24))
        );

        // Focusing another pane unzooms; focusing the zoomed pane keeps zoom.
        assert!(tab.focus(2));
        assert_eq!(tab.zoomed_pane_id(), Some(2));
        assert!(tab.focus(1));
        assert_eq!(tab.zoomed_pane_id(), None);
        assert_eq!(tab.focused_pane_id(), 1);
        assert_eq!(tab.toggle_zoom(1), Ok(true));
        assert_eq!(tab.next_pane(), 2);
        assert_eq!(tab.zoomed_pane_id(), None);

        // Splitting while zoomed unzooms and focuses the new pane.
        assert_eq!(tab.toggle_zoom(2), Ok(true));
        assert!(tab.add_pane(3, area).is_ok());
        assert_eq!(tab.zoomed_pane_id(), None);
        assert_eq!(tab.focused_pane_id(), 3);

        // Closing the zoomed pane drops zoom.
        assert_eq!(tab.toggle_zoom(3), Ok(true));
        assert_eq!(tab.close_pane(3), Ok(Some(2)));
        assert_eq!(tab.zoomed_pane_id(), None);
    }

    #[test]
    fn layout_tab_floating_pane_geometry_focus_close_and_promotion() {
        let area = Rect::new(0, 1, 80, 23);
        let mut tab = Tab::new(1);
        tab.add_pane(2, area).expect("pane 2");
        let inner = tab.planned_floating_rect(area).expect("floating rect");
        assert_eq!(inner, Rect::new(11, 5, 58, 15));
        assert_eq!(tab.add_floating_pane(3, area), Ok(inner));
        assert_eq!(tab.focused_pane_id(), 3);
        assert_eq!(tab.floating_pane_id(), Some(3));
        assert_eq!(tab.pane_ids(), vec![1, 2, 3]);
        assert_eq!(
            tab.add_floating_pane(4, area),
            Err(LayoutError::FloatingPaneExists)
        );
        assert_eq!(
            tab.split_preview(4, area),
            Err(LayoutError::FloatingPane(3))
        );
        let geometry = tab.geometry(area);
        assert_eq!(geometry.pane(3), Some(inner));
        assert_eq!(geometry.panes.len(), 3);
        let (outer, _) = tab.floating_rects(area).expect("outer");
        assert_eq!(outer, Rect::new(10, 4, 60, 17));

        // Zooming the floating pane hides the border; unzooming restores it.
        assert_eq!(tab.toggle_zoom(3), Ok(true));
        assert_eq!(tab.geometry(area).pane(3), Some(area));
        assert_eq!(tab.floating_rects(area), None);
        assert_eq!(tab.toggle_zoom(3), Ok(false));
        assert!(tab.floating_rects(area).is_some());

        // Focusing a tile keeps the floating pane; next-pane cycles back to it.
        assert!(tab.focus(1));
        assert_eq!(tab.floating_pane_id(), Some(3));
        assert_eq!(tab.next_pane(), 2);
        assert_eq!(tab.next_pane(), 3);

        // Closing the floating pane leaves tiles and focuses the previous pane.
        assert_eq!(tab.close_pane(3), Ok(Some(2)));
        assert_eq!(tab.floating_pane_id(), None);
        assert_eq!(tab.focused_pane_id(), 2);
        assert_eq!(tab.pane_ids(), vec![1, 2]);

        // Closing the last tiled pane while floating promotes the floating pane.
        let inner = tab.planned_floating_rect(area).expect("floating rect");
        assert_eq!(tab.add_floating_pane(4, area), Ok(inner));
        assert_eq!(tab.close_pane(1), Ok(Some(4)));
        assert_eq!(tab.close_pane(2), Ok(Some(4)));
        assert_eq!(tab.floating_pane_id(), None);
        assert_eq!(tab.focused_pane_id(), 4);
        assert_eq!(tab.pane_ids(), vec![4]);
        assert_eq!(tab.geometry(area).pane(4), Some(area));
    }

    #[test]
    fn layout_tab_caps_allow_up_to_32_tabs_and_64_panes() {
        for count in 0..MAX_TABS {
            assert_eq!(check_tab_limit(count), Ok(()));
        }
        assert_eq!(check_tab_limit(MAX_TABS), Err(32));
        assert_eq!(check_tab_limit(33), Err(32));
        for count in 0..MAX_PANES_PER_SESSION {
            assert_eq!(check_pane_limit(count), Ok(()));
        }
        assert_eq!(check_pane_limit(MAX_PANES_PER_SESSION), Err(64));
        assert_eq!(check_pane_limit(100), Err(64));
        assert_eq!(MAX_TABS, 32);
        assert_eq!(MAX_PANES_PER_SESSION, 64);
    }
}

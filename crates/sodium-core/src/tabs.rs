//! Tabs, stable focus and session caps (R5–R8, R65–R67, R82).

use crate::layout::{
    Axis, Layout, LayoutError, LayoutGeometry, Rect, focus_after_close, next_leaf,
};

pub const MAX_TABS: usize = 32;
pub const MAX_PANES_PER_SESSION: usize = 64;

/// A tab's pane layout and remembered focused pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tab {
    layout: Layout,
    focused: u32,
    title: String,
    auto_title: String,
}

impl Tab {
    pub fn new(pane_id: u32) -> Self {
        Self {
            layout: Layout::leaf(pane_id),
            focused: pane_id,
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

    /// Pane ids in depth-first layout order.
    pub fn pane_ids(&self) -> Vec<u32> {
        self.layout.leaves()
    }

    pub fn contains_pane(&self, pane_id: u32) -> bool {
        self.layout.contains_pane(pane_id)
    }

    pub fn focus(&mut self, pane_id: u32) -> bool {
        if self.layout.contains_pane(pane_id) {
            self.focused = pane_id;
            true
        } else {
            false
        }
    }

    /// Cycle focus to the next leaf in layout order, wrapping (R67).
    pub fn next_pane(&mut self) -> u32 {
        let leaves = self.layout.leaves();
        if let Some(next) = next_leaf(&leaves, self.focused) {
            self.focused = next;
        }
        self.focused
    }

    pub fn geometry(&self, area: Rect) -> LayoutGeometry {
        self.layout.geometry(area)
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
        let mut preview = self.layout.clone();
        preview.split_focused_with_cell_size(self.focused, new_pane, area, cell_w_px, cell_h_px)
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
        let (_, rect) = self.layout.split_focused_with_cell_size(
            self.focused,
            new_pane,
            area,
            cell_w_px,
            cell_h_px,
        )?;
        self.focused = new_pane;
        Ok(rect)
    }

    /// Close a pane, collapsing its sibling and focusing the previous leaf or first.
    ///
    /// Returns `Ok(None)` when the last pane of the tab was removed.
    pub fn close_pane(&mut self, pane_id: u32) -> Result<Option<u32>, LayoutError> {
        let before = self.layout.leaves();
        if !before.contains(&pane_id) {
            return Err(LayoutError::PaneNotFound(pane_id));
        }
        if before.len() == 1 {
            return Ok(None);
        }
        self.layout.remove_leaf(pane_id)?;
        let after = self.layout.leaves();
        let new_focus = focus_after_close(&before, pane_id, &after)
            .ok_or(LayoutError::PaneNotFound(pane_id))?;
        self.focused = new_focus;
        Ok(Some(new_focus))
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

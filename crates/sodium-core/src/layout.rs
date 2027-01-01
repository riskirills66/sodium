//! Binary space-partition pane layout and pane rectangles (R65–R69, R82).

use std::fmt;

/// A rectangle in composed-grid cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rect {
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
}

impl Rect {
    pub const fn new(x: u16, y: u16, width: u16, height: u16) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub const fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }

    pub const fn contains(&self, x: u16, y: u16) -> bool {
        x >= self.x
            && y >= self.y
            && (x as u32) < self.x as u32 + self.width as u32
            && (y as u32) < self.y as u32 + self.height as u32
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Axis {
    LeftRight,
    TopBottom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DividerOrientation {
    Vertical,
    Horizontal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Divider {
    pub rect: Rect,
    pub orientation: DividerOrientation,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaneRect {
    pub pane_id: u32,
    pub rect: Rect,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LayoutGeometry {
    pub panes: Vec<PaneRect>,
    pub dividers: Vec<Divider>,
}

impl LayoutGeometry {
    pub fn pane(&self, pane_id: u32) -> Option<Rect> {
        self.panes
            .iter()
            .find(|pane| pane.pane_id == pane_id)
            .map(|pane| pane.rect)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LayoutError {
    NoRoom,
    PaneNotFound(u32),
    DuplicatePane(u32),
    LastPane,
}

impl fmt::Display for LayoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LayoutError::NoRoom => f.write_str("no room for a new pane"),
            LayoutError::PaneNotFound(pane) => write!(f, "pane {pane} not found"),
            LayoutError::DuplicatePane(pane) => write!(f, "pane {pane} already exists"),
            LayoutError::LastPane => f.write_str("cannot remove the last pane"),
        }
    }
}

impl std::error::Error for LayoutError {}

/// A binary space-partition tree whose leaves are stable pane ids.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Layout {
    Leaf {
        pane_id: u32,
    },
    Split {
        axis: Axis,
        first: Box<Layout>,
        second: Box<Layout>,
    },
}

impl Layout {
    pub fn leaf(pane_id: u32) -> Self {
        Layout::Leaf { pane_id }
    }

    /// Leaf pane ids in depth-first layout order.
    pub fn leaves(&self) -> Vec<u32> {
        let mut leaves = Vec::new();
        self.collect_leaves(&mut leaves);
        leaves
    }

    fn collect_leaves(&self, leaves: &mut Vec<u32>) {
        match self {
            Layout::Leaf { pane_id } => leaves.push(*pane_id),
            Layout::Split { first, second, .. } => {
                first.collect_leaves(leaves);
                second.collect_leaves(leaves);
            }
        }
    }

    pub fn contains_pane(&self, pane_id: u32) -> bool {
        match self {
            Layout::Leaf { pane_id: id } => *id == pane_id,
            Layout::Split { first, second, .. } => {
                first.contains_pane(pane_id) || second.contains_pane(pane_id)
            }
        }
    }

    /// Compute every pane rectangle and separator cell for `area`.
    pub fn geometry(&self, area: Rect) -> LayoutGeometry {
        let mut geometry = LayoutGeometry::default();
        self.collect_geometry(area, &mut geometry);
        geometry
    }

    fn collect_geometry(&self, rect: Rect, geometry: &mut LayoutGeometry) {
        match self {
            Layout::Leaf { pane_id } => geometry.panes.push(PaneRect {
                pane_id: *pane_id,
                rect,
            }),
            Layout::Split {
                axis,
                first,
                second,
            } => {
                let split = split_rect(rect, *axis);
                geometry.dividers.push(split.divider);
                first.collect_geometry(split.first, geometry);
                second.collect_geometry(split.second, geometry);
            }
        }
    }

    /// Split the focused leaf using square cells, placing `new_pane` to the right or below.
    pub fn split_focused(
        &mut self,
        focused: u32,
        new_pane: u32,
        area: Rect,
    ) -> Result<(Axis, Rect), LayoutError> {
        self.split_focused_with_cell_size(focused, new_pane, area, 1, 1)
    }

    /// Split the focused leaf, placing `new_pane` to the right when its visual pixel
    /// width is at least its pixel height, otherwise below (R66, R69).
    ///
    /// Returns the chosen split axis and the new pane's inner rectangle. On failure
    /// the layout is unchanged.
    pub fn split_focused_with_cell_size(
        &mut self,
        focused: u32,
        new_pane: u32,
        area: Rect,
        cell_w_px: u16,
        cell_h_px: u16,
    ) -> Result<(Axis, Rect), LayoutError> {
        if !self.contains_pane(focused) {
            return Err(LayoutError::PaneNotFound(focused));
        }
        if self.contains_pane(new_pane) {
            return Err(LayoutError::DuplicatePane(new_pane));
        }
        let geometry = self.geometry(area);
        let focused_rect = geometry
            .pane(focused)
            .ok_or(LayoutError::PaneNotFound(focused))?;
        let cell_w = u32::from(cell_w_px.max(1));
        let cell_h = u32::from(cell_h_px.max(1));
        let width_px = u32::from(focused_rect.width) * cell_w;
        let height_px = u32::from(focused_rect.height) * cell_h;
        let axis = if width_px >= height_px {
            Axis::LeftRight
        } else {
            Axis::TopBottom
        };
        let fits = match axis {
            Axis::LeftRight => focused_rect.width >= 3,
            Axis::TopBottom => focused_rect.height >= 3,
        };
        if !fits {
            return Err(LayoutError::NoRoom);
        }
        if !self.replace_leaf_with_split(focused, axis, new_pane) {
            return Err(LayoutError::PaneNotFound(focused));
        }
        let geometry = self.geometry(area);
        let new_rect = geometry
            .pane(new_pane)
            .ok_or(LayoutError::PaneNotFound(new_pane))?;
        Ok((axis, new_rect))
    }

    fn replace_leaf_with_split(&mut self, target: u32, axis: Axis, new_pane: u32) -> bool {
        match self {
            Layout::Leaf { pane_id } => {
                if *pane_id != target {
                    return false;
                }
                *self = Layout::Split {
                    axis,
                    first: Box::new(Layout::Leaf { pane_id: target }),
                    second: Box::new(Layout::Leaf { pane_id: new_pane }),
                };
                true
            }
            Layout::Split { first, second, .. } => {
                if first.contains_pane(target) {
                    first.replace_leaf_with_split(target, axis, new_pane)
                } else if second.contains_pane(target) {
                    second.replace_leaf_with_split(target, axis, new_pane)
                } else {
                    false
                }
            }
        }
    }

    /// Remove a leaf and promote its sibling. Removing the last leaf is an error.
    pub fn remove_leaf(&mut self, pane_id: u32) -> Result<(), LayoutError> {
        if !self.contains_pane(pane_id) {
            return Err(LayoutError::PaneNotFound(pane_id));
        }
        if matches!(self, Layout::Leaf { .. }) {
            return Err(LayoutError::LastPane);
        }
        if self.remove_leaf_inner(pane_id) {
            Ok(())
        } else {
            Err(LayoutError::PaneNotFound(pane_id))
        }
    }

    fn remove_leaf_inner(&mut self, pane_id: u32) -> bool {
        let Layout::Split { first, second, .. } = self else {
            return false;
        };
        if matches!(first.as_ref(), Layout::Leaf { pane_id: id } if *id == pane_id) {
            *self = second.as_ref().clone();
            return true;
        }
        if matches!(second.as_ref(), Layout::Leaf { pane_id: id } if *id == pane_id) {
            *self = first.as_ref().clone();
            return true;
        }
        first.remove_leaf_inner(pane_id) || second.remove_leaf_inner(pane_id)
    }
}

struct SplitRects {
    first: Rect,
    second: Rect,
    divider: Divider,
}

fn split_rect(rect: Rect, axis: Axis) -> SplitRects {
    match axis {
        Axis::LeftRight => {
            let available = rect.width.saturating_sub(1);
            let first_width = available / 2;
            let second_width = available - first_width;
            let divider_x = rect.x + first_width;
            SplitRects {
                first: Rect::new(rect.x, rect.y, first_width, rect.height),
                second: Rect::new(divider_x + 1, rect.y, second_width, rect.height),
                divider: Divider {
                    rect: Rect::new(divider_x, rect.y, 1, rect.height),
                    orientation: DividerOrientation::Vertical,
                },
            }
        }
        Axis::TopBottom => {
            let available = rect.height.saturating_sub(1);
            let first_height = available / 2;
            let second_height = available - first_height;
            let divider_y = rect.y + first_height;
            SplitRects {
                first: Rect::new(rect.x, rect.y, rect.width, first_height),
                second: Rect::new(rect.x, divider_y + 1, rect.width, second_height),
                divider: Divider {
                    rect: Rect::new(rect.x, divider_y, rect.width, 1),
                    orientation: DividerOrientation::Horizontal,
                },
            }
        }
    }
}

/// Compose a stable pane id with a new pane's id.
pub fn placeholder_pane_id() -> u32 {
    u32::MAX
}

/// The next leaf in depth-first layout order, wrapping around (R67).
pub fn next_leaf(leaves: &[u32], current: u32) -> Option<u32> {
    if leaves.is_empty() {
        return None;
    }
    let index = leaves.iter().position(|id| *id == current).unwrap_or(0);
    Some(leaves[(index + 1) % leaves.len()])
}

/// The pane to focus after closing `closed`, preferring the previous leaf or first.
pub fn focus_after_close(leaves_before: &[u32], closed: u32, leaves_after: &[u32]) -> Option<u32> {
    if leaves_after.is_empty() {
        return None;
    }
    let index = leaves_before
        .iter()
        .position(|id| *id == closed)
        .unwrap_or(0);
    if index > 0 {
        Some(leaves_after[(index - 1).min(leaves_after.len() - 1)])
    } else {
        Some(leaves_after[0])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_split_uses_visual_cell_aspect_not_cell_counts() {
        let mut layout = Layout::leaf(1);
        let area = Rect::new(0, 0, 156, 36);
        let (axis, new_rect) = layout
            .split_focused_with_cell_size(1, 2, area, 10, 22)
            .expect("first split");
        assert_eq!(axis, Axis::LeftRight);
        assert_eq!(new_rect, Rect::new(78, 0, 78, 36));

        // 78x36 cells is 780x792 pixels: visually taller than wide, so split below.
        let (axis, new_rect) = layout
            .split_focused_with_cell_size(2, 3, area, 10, 22)
            .expect("second split");
        assert_eq!(axis, Axis::TopBottom);
        assert_eq!(new_rect, Rect::new(78, 18, 78, 18));
    }

    #[test]
    fn layout_splits_landscape_to_the_right() {
        let mut layout = Layout::leaf(1);
        let area = Rect::new(0, 1, 21, 10);
        let (axis, new_rect) = layout.split_focused(1, 2, area).expect("split");
        assert_eq!(axis, Axis::LeftRight);
        assert_eq!(new_rect, Rect::new(11, 1, 10, 10));
        let geometry = layout.geometry(area);
        assert_eq!(
            geometry.panes,
            vec![
                PaneRect {
                    pane_id: 1,
                    rect: Rect::new(0, 1, 10, 10)
                },
                PaneRect {
                    pane_id: 2,
                    rect: Rect::new(11, 1, 10, 10)
                },
            ]
        );
        assert_eq!(
            geometry.dividers,
            vec![Divider {
                rect: Rect::new(10, 1, 1, 10),
                orientation: DividerOrientation::Vertical,
            }]
        );
    }

    #[test]
    fn layout_splits_portrait_below_and_square_to_the_right() {
        let area = Rect::new(0, 0, 10, 21);
        let mut portrait = Layout::leaf(1);
        let (axis, new_rect) = portrait.split_focused(1, 2, area).expect("portrait split");
        assert_eq!(axis, Axis::TopBottom);
        assert_eq!(new_rect, Rect::new(0, 11, 10, 10));
        let geometry = portrait.geometry(area);
        assert_eq!(
            geometry.dividers,
            vec![Divider {
                rect: Rect::new(0, 10, 10, 1),
                orientation: DividerOrientation::Horizontal,
            }]
        );
        assert_eq!(geometry.panes[0].rect, Rect::new(0, 0, 10, 10));
        assert_eq!(geometry.panes[1].rect, Rect::new(0, 11, 10, 10));

        let square = Rect::new(0, 0, 9, 9);
        let mut layout = Layout::leaf(1);
        let (axis, new_rect) = layout.split_focused(1, 2, square).expect("square split");
        assert_eq!(axis, Axis::LeftRight);
        assert_eq!(new_rect, Rect::new(5, 0, 4, 9));
        let geometry = layout.geometry(square);
        assert_eq!(geometry.panes[0].rect, Rect::new(0, 0, 4, 9));
        assert_eq!(geometry.panes[1].rect, Rect::new(5, 0, 4, 9));
    }

    #[test]
    fn layout_split_uses_focused_pane_not_whole_area() {
        let area = Rect::new(0, 1, 40, 20);
        let mut layout = Layout::leaf(1);
        layout.split_focused(1, 2, area).expect("first split");
        // Focus pane 2 (right half 20x20, square -> LeftRight) then split it.
        let (axis, new_rect) = layout.split_focused(2, 3, area).expect("second split");
        assert_eq!(axis, Axis::LeftRight);
        let geometry = layout.geometry(area);
        let pane2 = geometry.pane(2).unwrap();
        assert_eq!(pane2, Rect::new(20, 1, 9, 20));
        assert_eq!(new_rect, Rect::new(30, 1, 10, 20));
        // Pane 1 is untouched by the nested split.
        assert_eq!(geometry.pane(1).unwrap(), Rect::new(0, 1, 19, 20));
        assert_eq!(geometry.dividers.len(), 2);
    }

    #[test]
    fn layout_rejects_minimum_size_splits_without_mutating() {
        for (area, expected_ok) in [
            (Rect::new(0, 0, 2, 2), false),
            (Rect::new(0, 0, 2, 1), false),
            (Rect::new(0, 0, 1, 2), false),
            (Rect::new(0, 0, 1, 1), false),
            (Rect::new(0, 0, 3, 1), true),
            (Rect::new(0, 0, 1, 3), true),
        ] {
            let mut layout = Layout::leaf(1);
            let before = layout.clone();
            let result = layout.split_focused(1, 2, area);
            if expected_ok {
                assert!(result.is_ok(), "area {area:?} should split");
            } else {
                assert_eq!(result, Err(LayoutError::NoRoom), "area {area:?}");
                assert_eq!(layout, before, "failed split must not mutate layout");
                assert_eq!(LayoutError::NoRoom.to_string(), "no room for a new pane");
            }
        }
    }

    #[test]
    fn layout_rejects_unknown_focus_and_duplicate_panes() {
        let area = Rect::new(0, 0, 20, 10);
        let mut layout = Layout::leaf(1);
        assert_eq!(
            layout.split_focused(9, 2, area),
            Err(LayoutError::PaneNotFound(9))
        );
        assert_eq!(
            layout.split_focused(1, 1, area),
            Err(LayoutError::DuplicatePane(1))
        );
        assert_eq!(layout.leaves(), vec![1]);
        let n = layout.split_focused(1, 2, area).expect("split");
        assert_eq!(n.0, Axis::LeftRight);
        assert_eq!(
            layout.split_focused(1, 2, area),
            Err(LayoutError::DuplicatePane(2))
        );
    }

    #[test]
    fn layout_collapses_removed_leaf_to_sibling() {
        let area = Rect::new(0, 0, 21, 10);
        let mut layout = Layout::leaf(1);
        layout.split_focused(1, 2, area).expect("split 1");
        // Split pane 2 (rect 10x10 at x=11) into 2 and 3.
        layout.split_focused(2, 3, area).expect("split 2");
        assert_eq!(layout.leaves(), vec![1, 2, 3]);
        layout.remove_leaf(2).expect("remove 2");
        assert_eq!(layout.leaves(), vec![1, 3]);
        let geometry = layout.geometry(area);
        assert_eq!(geometry.panes.len(), 2);
        assert_eq!(geometry.dividers.len(), 1);
        assert_eq!(geometry.pane(1).unwrap(), Rect::new(0, 0, 10, 10));
        assert_eq!(geometry.pane(3).unwrap(), Rect::new(11, 0, 10, 10));

        layout.remove_leaf(1).expect("remove 1");
        assert_eq!(layout.leaves(), vec![3]);
        assert_eq!(
            layout.geometry(area).panes,
            vec![PaneRect {
                pane_id: 3,
                rect: area
            }]
        );
        assert_eq!(layout.remove_leaf(3), Err(LayoutError::LastPane));
        assert_eq!(layout.remove_leaf(99), Err(LayoutError::PaneNotFound(99)));
    }

    #[test]
    fn layout_focus_cycle_and_close_focus_rules() {
        let leaves = vec![10, 20, 30, 40];
        assert_eq!(next_leaf(&leaves, 10), Some(20));
        assert_eq!(next_leaf(&leaves, 30), Some(40));
        assert_eq!(next_leaf(&leaves, 40), Some(10));
        assert_eq!(next_leaf(&[], 1), None);
        assert_eq!(focus_after_close(&leaves, 10, &[20, 30, 40]), Some(20));
        assert_eq!(focus_after_close(&leaves, 20, &[10, 30, 40]), Some(10));
        assert_eq!(focus_after_close(&leaves, 30, &[10, 20, 40]), Some(20));
        assert_eq!(focus_after_close(&leaves, 40, &[10, 20, 30]), Some(30));
        assert_eq!(focus_after_close(&[10], 10, &[]), None);
    }

    #[test]
    fn layout_has_nested_divider_junctions() {
        let area = Rect::new(0, 0, 21, 11);
        let mut layout = Layout::leaf(1);
        layout.split_focused(1, 2, area).expect("split 1");
        // Pane 2 is 10x11 at x=11; portrait -> TopBottom, creates horizontal divider in pane 2.
        layout.split_focused(2, 3, area).expect("split 2");
        let geometry = layout.geometry(area);
        assert_eq!(geometry.panes.len(), 3);
        let vertical = geometry
            .dividers
            .iter()
            .find(|divider| divider.orientation == DividerOrientation::Vertical)
            .expect("vertical");
        let horizontal = geometry
            .dividers
            .iter()
            .find(|divider| divider.orientation == DividerOrientation::Horizontal)
            .expect("horizontal");
        assert_eq!(vertical.rect, Rect::new(10, 0, 1, 11));
        // Pane 2 is at x=11..21, y=0..11: vertical split gives first height 5, divider y=5.
        assert_eq!(horizontal.rect, Rect::new(11, 5, 10, 1));
        // Horizontal divider touches the vertical divider at (10, 5).
        assert!(vertical.rect.contains(10, 5));
        assert!(horizontal.rect.contains(11, 5));
    }
}

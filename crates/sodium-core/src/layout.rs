//! Binary space-partition pane layout and pane rectangles (R65–R69, R82).

use std::fmt;

use sodium_proto::{CellMetrics, PaneResizeDirection};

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

/// Centered 3/4 rectangles for a floating pane: outer border and inner terminal area.
pub fn floating_rects(area: Rect) -> Option<(Rect, Rect)> {
    if area.is_empty() || area.width < 3 || area.height < 3 {
        return None;
    }
    let width = ((u32::from(area.width) * 3 / 4)
        .max(3)
        .min(u32::from(area.width))) as u16;
    let height = ((u32::from(area.height) * 3 / 4)
        .max(3)
        .min(u32::from(area.height))) as u16;
    let x = area.x + (area.width - width) / 2;
    let y = area.y + (area.height - height) / 2;
    let outer = Rect::new(x, y, width, height);
    let inner = Rect::new(x + 1, y + 1, width - 2, height - 2);
    Some((outer, inner))
}

/// Visible geometry for a tab: zoomed pane fills the area, otherwise tiles plus an optional
/// centered floating pane overlay.
pub fn tab_geometry(
    layout: &Layout,
    area: Rect,
    floating_pane: Option<u32>,
    zoomed_pane: Option<u32>,
) -> LayoutGeometry {
    if let Some(zoomed) = zoomed_pane
        && (layout.contains_pane(zoomed) || floating_pane == Some(zoomed))
    {
        return LayoutGeometry {
            panes: vec![PaneRect {
                pane_id: zoomed,
                rect: area,
            }],
            dividers: Vec::new(),
        };
    }
    let mut geometry = layout.geometry(area);
    if let Some(floating) = floating_pane
        && let Some((_, inner)) = floating_rects(area)
    {
        geometry.panes.push(PaneRect {
            pane_id: floating,
            rect: inner,
        });
    }
    geometry
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LayoutError {
    NoRoom,
    NoRoomFloating,
    PaneNotFound(u32),
    DuplicatePane(u32),
    LastPane,
    FloatingPane(u32),
    FloatingPaneExists,
    FloatingResize,
    FloatingSwap,
}

impl fmt::Display for LayoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LayoutError::NoRoom => f.write_str("no room for a new pane"),
            LayoutError::NoRoomFloating => f.write_str("no room for a floating pane"),
            LayoutError::PaneNotFound(pane) => write!(f, "pane {pane} not found"),
            LayoutError::DuplicatePane(pane) => write!(f, "pane {pane} already exists"),
            LayoutError::LastPane => f.write_str("cannot remove the last pane"),
            LayoutError::FloatingPane(_) => {
                f.write_str("cannot split a floating pane; focus a tiled pane first")
            }
            LayoutError::FloatingPaneExists => f.write_str("tab already has a floating pane"),
            LayoutError::FloatingResize => {
                f.write_str("cannot resize a floating pane; focus a tiled pane first")
            }
            LayoutError::FloatingSwap => {
                f.write_str("cannot swap a floating pane; focus a tiled pane first")
            }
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
        /// First child's share of the available axis length, in 1/1000 units.
        share: u16,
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

    /// Minimum width in cells this subtree needs to keep every pane at least 1x1.
    pub fn min_width(&self) -> u16 {
        match self {
            Layout::Leaf { .. } => 1,
            Layout::Split {
                axis: Axis::LeftRight,
                first,
                second,
                ..
            } => first
                .min_width()
                .saturating_add(1)
                .saturating_add(second.min_width()),
            Layout::Split {
                axis: Axis::TopBottom,
                first,
                second,
                ..
            } => first.min_width().max(second.min_width()),
        }
    }

    /// Minimum height in cells this subtree needs to keep every pane at least 1x1.
    pub fn min_height(&self) -> u16 {
        match self {
            Layout::Leaf { .. } => 1,
            Layout::Split {
                axis: Axis::TopBottom,
                first,
                second,
                ..
            } => first
                .min_height()
                .saturating_add(1)
                .saturating_add(second.min_height()),
            Layout::Split {
                axis: Axis::LeftRight,
                first,
                second,
                ..
            } => first.min_height().max(second.min_height()),
        }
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
                share,
            } => {
                let (min_first, min_second) = match axis {
                    Axis::LeftRight => (first.min_width(), second.min_width()),
                    Axis::TopBottom => (first.min_height(), second.min_height()),
                };
                let split = split_rect(rect, *axis, *share, min_first, min_second);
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
        self.split_focused_with_cell_metrics(
            focused,
            new_pane,
            area,
            CellMetrics::from_px(cell_w_px, cell_h_px),
        )
    }

    /// Like [`Layout::split_focused_with_cell_size`] using subpixel rendered cell
    /// metrics, so fractional DPI-scaled cells decide the orientation accurately.
    pub fn split_focused_with_cell_metrics(
        &mut self,
        focused: u32,
        new_pane: u32,
        area: Rect,
        cell_metrics: CellMetrics,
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
        let cell_w = u64::from(cell_metrics.width_milli_px.max(1000));
        let cell_h = u64::from(cell_metrics.height_milli_px.max(1000));
        let width_px = u64::from(focused_rect.width) * cell_w;
        let height_px = u64::from(focused_rect.height) * cell_h;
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
                    share: DEFAULT_SHARE,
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

    /// Resize the nearest border of `pane_id` in `direction` by up to `cells`.
    pub fn resize_pane(
        &mut self,
        pane_id: u32,
        direction: PaneResizeDirection,
        cells: u16,
        area: Rect,
    ) -> Result<bool, LayoutError> {
        if !self.contains_pane(pane_id) {
            return Err(LayoutError::PaneNotFound(pane_id));
        }
        if cells == 0 {
            return Ok(false);
        }
        Ok(self
            .resize_pane_inner(pane_id, direction, cells, area)
            .unwrap_or(false))
    }

    fn resize_pane_inner(
        &mut self,
        pane_id: u32,
        direction: PaneResizeDirection,
        cells: u16,
        rect: Rect,
    ) -> Option<bool> {
        let Layout::Split {
            axis,
            first,
            second,
            share,
        } = self
        else {
            return None;
        };
        let axis = *axis;
        let in_first = first.contains_pane(pane_id);
        let in_second = second.contains_pane(pane_id);
        if !in_first && !in_second {
            return None;
        }
        let (min_first, min_second) = match axis {
            Axis::LeftRight => (first.min_width(), second.min_width()),
            Axis::TopBottom => (first.min_height(), second.min_height()),
        };
        let current = split_rect(rect, axis, *share, min_first, min_second);
        if in_first {
            if let Some(changed) = first.resize_pane_inner(pane_id, direction, cells, current.first)
            {
                return Some(changed);
            }
        } else if let Some(changed) =
            second.resize_pane_inner(pane_id, direction, cells, current.second)
        {
            return Some(changed);
        }
        // The arrow moves the matching axis border in that direction: the pane on the
        // near side shrinks and the pane on the far side grows, so both arrows work.
        let matches = matches!(
            (direction, axis),
            (
                PaneResizeDirection::Left | PaneResizeDirection::Right,
                Axis::LeftRight
            ) | (
                PaneResizeDirection::Up | PaneResizeDirection::Down,
                Axis::TopBottom
            )
        );
        if !matches {
            return None;
        }
        let available = match axis {
            Axis::LeftRight => rect.width.saturating_sub(1),
            Axis::TopBottom => rect.height.saturating_sub(1),
        };
        let current_first = match axis {
            Axis::LeftRight => current.first.width,
            Axis::TopBottom => current.first.height,
        };
        let max_first = available.saturating_sub(min_second);
        let lower = min_first.min(max_first);
        let delta = match direction {
            PaneResizeDirection::Left | PaneResizeDirection::Up => -i32::from(cells),
            PaneResizeDirection::Right | PaneResizeDirection::Down => i32::from(cells),
        };
        let desired = (i32::from(current_first) + delta)
            .clamp(i32::from(lower), i32::from(max_first.max(lower))) as u16;
        if desired == current_first {
            return Some(false);
        }
        *share = share_for_length(available, desired);
        Some(true)
    }

    /// Swap the layout positions of two panes, keeping split ratios and pane ids intact.
    pub fn swap_panes(&mut self, first_pane: u32, second_pane: u32) -> bool {
        if first_pane == second_pane
            || !self.contains_pane(first_pane)
            || !self.contains_pane(second_pane)
        {
            return false;
        }
        self.swap_leaf_ids(first_pane, second_pane);
        true
    }

    fn swap_leaf_ids(&mut self, first_pane: u32, second_pane: u32) {
        match self {
            Layout::Leaf { pane_id } => {
                if *pane_id == first_pane {
                    *pane_id = second_pane;
                } else if *pane_id == second_pane {
                    *pane_id = first_pane;
                }
            }
            Layout::Split { first, second, .. } => {
                first.swap_leaf_ids(first_pane, second_pane);
                second.swap_leaf_ids(first_pane, second_pane);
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

const DEFAULT_SHARE: u16 = 500;

struct SplitRects {
    first: Rect,
    second: Rect,
    divider: Divider,
}

fn split_length(available: u16, share: u16, min_first: u16, min_second: u16) -> u16 {
    let max_first = available.saturating_sub(min_second);
    let lower = min_first.min(max_first);
    let raw = (u32::from(available) * u32::from(share.min(1000)) / 1000) as u16;
    raw.clamp(lower, max_first)
}

fn share_for_length(available: u16, desired: u16) -> u16 {
    if available == 0 {
        return DEFAULT_SHARE;
    }
    let share = (u32::from(desired) * 1000).div_ceil(u32::from(available));
    share.clamp(1, 999) as u16
}

fn split_rect(rect: Rect, axis: Axis, share: u16, min_first: u16, min_second: u16) -> SplitRects {
    match axis {
        Axis::LeftRight => {
            let available = rect.width.saturating_sub(1);
            let first_width = split_length(available, share, min_first, min_second);
            let second_width = available.saturating_sub(first_width);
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
            let first_height = split_length(available, share, min_first, min_second);
            let second_height = available.saturating_sub(first_height);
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
    fn layout_split_uses_fractional_cell_metrics_for_tall_78x30_right_pane() {
        // 157x30 content splits into a 78x30 right pane after the first LeftRight split.
        let area = Rect::new(0, 0, 157, 30);
        let mut layout = Layout::leaf(1);
        layout.split_focused(1, 2, area).expect("first split");
        assert_eq!(
            layout.geometry(area).pane(2),
            Some(Rect::new(79, 0, 78, 30))
        );

        // Rendered cell metrics ~8.6 x 23 px (e.g. DPI-scaled): the right pane is
        // 78*8.6 = 670.8 px wide and 30*23 = 690 px tall, so it splits below.
        let tall = CellMetrics::from_milli_px(8600, 23000);
        let mut fractional = layout.clone();
        let (axis, new_rect) = fractional
            .split_focused_with_cell_metrics(2, 3, area, tall)
            .expect("split tall right pane");
        assert_eq!(axis, Axis::TopBottom);
        assert_eq!(new_rect, Rect::new(79, 15, 78, 15));
        assert_eq!(
            fractional.geometry(area).pane(2),
            Some(Rect::new(79, 0, 78, 14))
        );

        // Rounding the same cell to 9 px would wrongly split right; prove the test sees
        // the subpixel distinction.
        let rounded = CellMetrics::from_px(9, 23);
        assert_eq!(
            layout
                .split_focused_with_cell_metrics(2, 4, area, rounded)
                .expect("split rounded")
                .0,
            Axis::LeftRight
        );
    }

    #[test]
    fn layout_resize_moves_nearest_border_and_preserves_ratio() {
        let area = Rect::new(0, 0, 60, 20);
        let mut layout = Layout::leaf(1);
        layout.split_focused(1, 2, area).expect("split");
        assert_eq!(layout.geometry(area).pane(1), Some(Rect::new(0, 0, 29, 20)));
        assert_eq!(
            layout.geometry(area).pane(2),
            Some(Rect::new(30, 0, 30, 20))
        );

        assert_eq!(
            layout.resize_pane(2, PaneResizeDirection::Left, 5, area),
            Ok(true)
        );
        let resized = layout.geometry(area);
        assert_eq!(resized.pane(1), Some(Rect::new(0, 0, 24, 20)));
        assert_eq!(resized.pane(2), Some(Rect::new(25, 0, 35, 20)));

        let equal = {
            let mut original = Layout::leaf(1);
            original.split_focused(1, 2, area).expect("split");
            original.geometry(area)
        };

        // Right on the right-hand pane shrinks it back to the equal split.
        assert_eq!(
            layout.resize_pane(2, PaneResizeDirection::Right, 5, area),
            Ok(true)
        );
        assert_eq!(layout.geometry(area), equal);

        // Left on the left-hand pane shrinks it; Right grows it back.
        assert_eq!(
            layout.resize_pane(1, PaneResizeDirection::Left, 5, area),
            Ok(true)
        );
        let shrunk_left = layout.geometry(area);
        assert_eq!(shrunk_left.pane(1), Some(Rect::new(0, 0, 24, 20)));
        assert_eq!(shrunk_left.pane(2), Some(Rect::new(25, 0, 35, 20)));
        assert_eq!(
            layout.resize_pane(1, PaneResizeDirection::Right, 5, area),
            Ok(true)
        );
        assert_eq!(layout.geometry(area), equal);

        // Vertical arrows behave the same on a top/bottom split.
        let tall = Rect::new(0, 0, 20, 21);
        let mut vertical = Layout::leaf(1);
        vertical
            .split_focused_with_cell_size(1, 2, tall, 1, 2)
            .expect("vertical split");
        assert_eq!(
            vertical.geometry(tall).pane(1),
            Some(Rect::new(0, 0, 20, 10))
        );
        assert_eq!(
            vertical.geometry(tall).pane(2),
            Some(Rect::new(0, 11, 20, 10))
        );
        assert_eq!(
            vertical.resize_pane(1, PaneResizeDirection::Up, 3, tall),
            Ok(true)
        );
        assert_eq!(
            vertical.geometry(tall).pane(1),
            Some(Rect::new(0, 0, 20, 7))
        );
        assert_eq!(
            vertical.geometry(tall).pane(2),
            Some(Rect::new(0, 8, 20, 13))
        );
        assert_eq!(
            vertical.resize_pane(2, PaneResizeDirection::Down, 3, tall),
            Ok(true)
        );
        assert_eq!(
            vertical.geometry(tall).pane(1),
            Some(Rect::new(0, 0, 20, 10))
        );
        assert_eq!(
            vertical.geometry(tall).pane(2),
            Some(Rect::new(0, 11, 20, 10))
        );
        assert_eq!(
            vertical.resize_pane(2, PaneResizeDirection::Up, 3, tall),
            Ok(true)
        );
        assert_eq!(
            vertical.geometry(tall).pane(1),
            Some(Rect::new(0, 0, 20, 7))
        );
        assert_eq!(
            vertical.geometry(tall).pane(2),
            Some(Rect::new(0, 8, 20, 13))
        );
        assert_eq!(
            vertical.resize_pane(1, PaneResizeDirection::Down, 3, tall),
            Ok(true)
        );
        assert_eq!(
            vertical.geometry(tall).pane(1),
            Some(Rect::new(0, 0, 20, 10))
        );
        assert_eq!(
            vertical.geometry(tall).pane(2),
            Some(Rect::new(0, 11, 20, 10))
        );

        assert_eq!(
            layout.resize_pane(2, PaneResizeDirection::Left, 5, area),
            Ok(true)
        );
        let wider = Rect::new(0, 0, 120, 20);
        let ratio = layout.geometry(wider);
        assert_eq!(ratio.pane(1), Some(Rect::new(0, 0, 48, 20)));
        assert_eq!(ratio.pane(2), Some(Rect::new(49, 0, 71, 20)));
        assert_eq!(
            layout.resize_pane(2, PaneResizeDirection::Left, 0, area),
            Ok(false)
        );
        assert_eq!(
            layout.resize_pane(99, PaneResizeDirection::Left, 1, area),
            Err(LayoutError::PaneNotFound(99))
        );
    }

    #[test]
    fn layout_resize_clamps_to_nested_subtree_minimums() {
        let area = Rect::new(0, 0, 21, 10);
        let mut layout = Layout::leaf(1);
        layout.split_focused(1, 2, area).expect("root split");
        layout.split_focused(1, 3, area).expect("inner split");
        assert_eq!(layout.leaves(), vec![1, 3, 2]);
        // Inner left subtree needs 3 columns total (1 + divider + 1); with the
        // root divider and right leaf the whole tree needs 5.
        assert_eq!(layout.min_width(), 5);
        assert_eq!(
            layout.geometry(area).pane(2),
            Some(Rect::new(11, 0, 10, 10))
        );

        assert_eq!(
            layout.resize_pane(2, PaneResizeDirection::Left, 100, area),
            Ok(true)
        );
        let clamped = layout.geometry(area);
        assert_eq!(clamped.pane(1), Some(Rect::new(0, 0, 1, 10)));
        assert_eq!(clamped.pane(3), Some(Rect::new(2, 0, 1, 10)));
        assert_eq!(clamped.pane(2), Some(Rect::new(4, 0, 17, 10)));
        let before = layout.clone();
        assert_eq!(
            layout.resize_pane(2, PaneResizeDirection::Left, 5, area),
            Ok(false)
        );
        assert_eq!(layout, before);
    }

    #[test]
    fn layout_swap_exchanges_leaf_positions_and_keeps_ratios() {
        let area = Rect::new(0, 0, 40, 20);
        let mut layout = Layout::leaf(1);
        layout.split_focused(1, 2, area).expect("root split");
        layout.split_focused(2, 3, area).expect("inner split");
        assert_eq!(layout.leaves(), vec![1, 2, 3]);
        let before = layout.geometry(area);
        let pane1 = before.pane(1).unwrap();
        let pane2 = before.pane(2).unwrap();
        let pane3 = before.pane(3).unwrap();

        assert!(layout.swap_panes(1, 3));
        assert_eq!(layout.leaves(), vec![3, 2, 1]);
        let after = layout.geometry(area);
        assert_eq!(after.pane(1), Some(pane3));
        assert_eq!(after.pane(2), Some(pane2));
        assert_eq!(after.pane(3), Some(pane1));

        assert!(layout.swap_panes(1, 3));
        assert_eq!(layout.leaves(), vec![1, 2, 3]);
        assert_eq!(layout.geometry(area), before);
        assert!(!layout.swap_panes(1, 1));
        assert!(!layout.swap_panes(1, 99));
    }

    #[test]
    fn layout_floating_rectangles_center_and_reject_tiny_areas() {
        let area = Rect::new(0, 1, 20, 10);
        let (outer, inner) = floating_rects(area).expect("floating rect");
        assert_eq!(outer, Rect::new(2, 2, 15, 7));
        assert_eq!(inner, Rect::new(3, 3, 13, 5));
        let (outer, inner) = floating_rects(Rect::new(0, 0, 3, 3)).expect("minimum floating rect");
        assert_eq!(outer, Rect::new(0, 0, 3, 3));
        assert_eq!(inner, Rect::new(1, 1, 1, 1));
        assert_eq!(floating_rects(Rect::new(0, 0, 2, 5)), None);
        assert_eq!(floating_rects(Rect::new(0, 0, 5, 2)), None);
        assert_eq!(floating_rects(Rect::new(0, 0, 0, 0)), None);
    }

    #[test]
    fn layout_tab_geometry_zooms_hides_dividers_and_overlays_floating() {
        let area = Rect::new(0, 0, 20, 10);
        let mut layout = Layout::leaf(1);
        layout.split_focused(1, 2, area).expect("split");
        let zoomed = tab_geometry(&layout, area, None, Some(2));
        assert_eq!(
            zoomed.panes,
            vec![PaneRect {
                pane_id: 2,
                rect: area
            }]
        );
        assert!(zoomed.dividers.is_empty());

        let floating = tab_geometry(&layout, area, Some(3), None);
        assert_eq!(floating.panes.len(), 3);
        assert_eq!(floating.pane(3), Some(Rect::new(3, 2, 13, 5)));
        assert_eq!(floating.dividers.len(), 1);

        let zoomed_floating = tab_geometry(&layout, area, Some(3), Some(3));
        assert_eq!(
            zoomed_floating.panes,
            vec![PaneRect {
                pane_id: 3,
                rect: area
            }]
        );
        assert!(zoomed_floating.dividers.is_empty());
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

// SPDX-License-Identifier: GPL-3.0-or-later

//! Downscaled luminance probes used by the GUI automation to wait for visible
//! controls (e.g. the installer's Agree button) instead of fixed sleeps.
//!
//! Coordinates and thresholds are calibrated against the English macOS 26
//! recovery/installer UI at 2560×1600 (QEMU vmware-svga).

/// Guest pixels per grid cell in each direction.
pub const CELL: u16 = 4;

/// Rectangle in guest pixels; `x1`/`y1` are exclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x0: u16,
    pub y0: u16,
    pub x1: u16,
    pub y1: u16,
}

/// Downscaled luminance thumbnail of a guest frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LumaGrid {
    pub cols: u16,
    pub rows: u16,
    /// Mean luminance per cell, row-major.
    pub luma: Vec<u8>,
}

impl LumaGrid {
    /// Builds the thumbnail by averaging each 4×4 cell of an RGBA frame.
    /// A short pixel buffer yields an all-zero grid of the requested shape.
    pub fn from_rgba(pixels: &[u8], width: u16, height: u16) -> Self {
        let cols = width.div_ceil(CELL);
        let rows = height.div_ceil(CELL);
        let mut luma = vec![0u8; usize::from(cols) * usize::from(rows)];
        if width == 0
            || height == 0
            || pixels.len() < usize::from(width) * usize::from(height) * 4
        {
            return Self { cols, rows, luma };
        }
        let width = usize::from(width);
        let height = usize::from(height);
        let step = usize::from(CELL);
        for cy in 0..usize::from(rows) {
            let y0 = cy * step;
            let y1 = (y0 + step).min(height);
            for cx in 0..usize::from(cols) {
                let x0 = cx * step;
                let x1 = (x0 + step).min(width);
                let mut sum = 0u32;
                for y in y0..y1 {
                    for x in x0..x1 {
                        let index = (y * width + x) * 4;
                        sum += (u32::from(pixels[index]) * 3
                            + u32::from(pixels[index + 1]) * 6
                            + u32::from(pixels[index + 2]))
                            / 10;
                    }
                }
                let count = ((y1 - y0) * (x1 - x0)) as u32;
                luma[cy * usize::from(cols) + cx] = (sum / count.max(1)).min(255) as u8;
            }
        }
        Self { cols, rows, luma }
    }

    /// Cells that fall inside `rect` (clamped to the grid).
    fn cell_bounds(&self, rect: Rect) -> Option<(u16, u16, u16, u16)> {
        let x0 = (rect.x0 / CELL).min(self.cols);
        let y0 = (rect.y0 / CELL).min(self.rows);
        let x1 = (rect.x1 / CELL).min(self.cols);
        let y1 = (rect.y1 / CELL).min(self.rows);
        (x0 < x1 && y0 < y1).then_some((x0, y0, x1, y1))
    }

    /// Fraction of cells in `rect` whose luminance is at least `threshold`.
    pub fn bright_fraction(&self, rect: Rect, threshold: u8) -> f32 {
        let Some((x0, y0, x1, y1)) = self.cell_bounds(rect) else {
            return 0.0;
        };
        let mut total = 0u32;
        let mut bright = 0u32;
        for y in y0..y1 {
            for x in x0..x1 {
                total += 1;
                if self.luma[usize::from(y) * usize::from(self.cols) + usize::from(x)] >= threshold
                {
                    bright += 1;
                }
            }
        }
        if total == 0 {
            0.0
        } else {
            bright as f32 / total as f32
        }
    }

    /// Fraction of cells whose luminance differs from `other` by at least
    /// `threshold`. Grids of different shapes count as completely changed.
    pub fn changed_fraction(&self, other: &LumaGrid, threshold: u8) -> f32 {
        if self.cols != other.cols || self.rows != other.rows || self.luma.len() != other.luma.len()
        {
            return 1.0;
        }
        if self.luma.is_empty() {
            return 0.0;
        }
        let changed = self
            .luma
            .iter()
            .zip(&other.luma)
            .filter(|(a, b)| a.abs_diff(**b) >= threshold)
            .count();
        changed as f32 / self.luma.len() as f32
    }
}

/// Guest rectangle of a standard installer pill button centered at `(x, y)`,
/// about 82×27 px. The white label sits in the middle; the probe is robust
/// to the exact click point as long as it is inside the button.
pub fn button_rect(x: u16, y: u16) -> Rect {
    Rect {
        x0: x.saturating_sub(41),
        y0: y.saturating_sub(13),
        x1: x.saturating_add(42),
        y1: y.saturating_add(14),
    }
}

/// Whether the standard button centered at `(x, y)` is visible and enabled.
///
/// Measured on the 2560×1600 English installer: enabled labels are white
/// (about 9–10 % of the button cells above 100/255), disabled labels are grey
/// (~90/255, 0 % of cells above 100/255), and empty background is far below.
pub fn button_enabled(grid: &LumaGrid, x: u16, y: u16) -> bool {
    grid.bright_fraction(button_rect(x, y), 100) >= 0.04
}

/// The "Untitled" volume icon on the installer disk-selection page.
pub fn disk_selection_visible(grid: &LumaGrid) -> bool {
    grid.bright_fraction(
        Rect {
            x0: 1160,
            y0: 660,
            x1: 1235,
            y1: 735,
        },
        100,
    ) >= 0.5
}

/// The Disk Utility row icon on the recovery main menu.
pub fn recovery_menu_visible(grid: &LumaGrid) -> bool {
    grid.bright_fraction(
        Rect {
            x0: 1070,
            y0: 620,
            x1: 1160,
            y1: 690,
        },
        100,
    ) >= 0.25
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid(cols: u16, rows: u16, luma: Vec<u8>) -> LumaGrid {
        LumaGrid { cols, rows, luma }
    }

    #[test]
    fn from_rgba_averages_cells_and_handles_short_buffers() {
        let mut pixels = vec![0u8; 4 * 4 * 4];
        for pixel in pixels.chunks_exact_mut(4) {
            pixel[0] = 200;
            pixel[1] = 200;
            pixel[2] = 200;
            pixel[3] = 255;
        }
        let thumbnail = LumaGrid::from_rgba(&pixels, 4, 4);
        assert_eq!((thumbnail.cols, thumbnail.rows), (1, 1));
        assert_eq!(thumbnail.luma, vec![200]);

        let empty = LumaGrid::from_rgba(&[0u8; 4], 8, 8);
        assert_eq!((empty.cols, empty.rows), (2, 2));
        assert_eq!(empty.luma, vec![0, 0, 0, 0]);
    }

    #[test]
    fn bright_fraction_counts_only_cells_in_the_rectangle() {
        let thumbnail = grid(4, 2, vec![0, 120, 0, 0, 0, 120, 0, 0]);
        let right_top = Rect {
            x0: 4,
            y0: 0,
            x1: 8,
            y1: 4,
        };
        assert_eq!(thumbnail.bright_fraction(right_top, 100), 1.0);
        assert_eq!(thumbnail.bright_fraction(right_top, 130), 0.0);
        let all = Rect {
            x0: 0,
            y0: 0,
            x1: 16,
            y1: 8,
        };
        assert_eq!(thumbnail.bright_fraction(all, 100), 0.25);
        // Empty rectangle and out-of-range rectangles never count.
        assert_eq!(
            thumbnail.bright_fraction(
                Rect {
                    x0: 8,
                    y0: 8,
                    x1: 8,
                    y1: 12
                },
                0
            ),
            0.0
        );
    }

    #[test]
    fn changed_fraction_compares_cells() {
        let before = grid(2, 1, vec![10, 10]);
        let same = grid(2, 1, vec![10, 11]);
        assert_eq!(before.changed_fraction(&same, 5), 0.0);
        let changed = grid(2, 1, vec![10, 60]);
        assert_eq!(before.changed_fraction(&changed, 5), 0.5);
        let resized = grid(3, 1, vec![10, 10, 10]);
        assert_eq!(before.changed_fraction(&resized, 5), 1.0);
    }

    /// A synthetic enabled pill button: bright label cells surrounded by a
    /// dimmer fill.
    fn synthetic_button_grid() -> LumaGrid {
        let mut thumbnail = grid(640, 400, vec![30; 640 * 400]);
        let rect = button_rect(1321, 849);
        let (x0, y0, x1, y1) = (
            rect.x0 / CELL,
            rect.y0 / CELL,
            rect.x1 / CELL,
            rect.y1 / CELL,
        );
        for y in y0..y1 {
            for x in x0..x1 {
                thumbnail.luma[usize::from(y) * 640 + usize::from(x)] = 45;
            }
        }
        // Label text rows in the middle of the pill.
        for y in (y0 + 2)..(y0 + 4) {
            for x in (x0 + 5)..(x1 - 5) {
                thumbnail.luma[usize::from(y) * 640 + usize::from(x)] = 180;
            }
        }
        thumbnail
    }

    #[test]
    fn enabled_button_probe_distinguishes_states() {
        let enabled = synthetic_button_grid();
        assert!(button_enabled(&enabled, 1321, 849));

        // Same pill with a grey (disabled) label.
        let mut disabled = enabled.clone();
        for cell in &mut disabled.luma {
            if *cell == 180 {
                *cell = 90;
            }
        }
        assert!(!button_enabled(&disabled, 1321, 849));

        // Empty dark background.
        let empty = grid(640, 400, vec![30; 640 * 400]);
        assert!(!button_enabled(&empty, 1321, 849));
    }

    #[test]
    fn recovery_and_disk_probes_react_to_their_icon_areas() {
        let mut recovery = grid(640, 400, vec![30; 640 * 400]);
        for y in 156..173 {
            for x in 268..290 {
                recovery.luma[y * 640 + x] = 200;
            }
        }
        assert!(recovery_menu_visible(&recovery));
        assert!(!disk_selection_visible(&recovery));

        let mut disk = grid(640, 400, vec![30; 640 * 400]);
        for y in 165..184 {
            for x in 290..309 {
                disk.luma[y * 640 + x] = 200;
            }
        }
        assert!(disk_selection_visible(&disk));
    }
}

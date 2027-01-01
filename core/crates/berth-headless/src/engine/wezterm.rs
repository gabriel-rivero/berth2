//! WezTerm's terminal model behind the [`TerminalEngine`] seam.
//!
//! Two model details shape this adapter. Random access is `&mut` while the seam
//! reads through `&self`, so cells come from [`Screen::with_phys_lines`], which
//! borrows rows without cloning. And the model has no viewport offset: the GUI
//! owns scrolling in WezTerm's own design, so this adapter tracks one itself.

use std::io::Write;
use std::sync::{Arc, Mutex};

use super::{EngineCell, TerminalEngine};
use crate::{ImageView, MouseEncoding, MouseMode, ScreenMeta};
use wezterm_surface::CursorVisibility;
use wezterm_term::color::{ColorAttribute, ColorPalette};
use wezterm_term::config::TerminalConfiguration;
use wezterm_term::{Intensity, Line, MouseEncoding as WezMouse, Terminal, TerminalSize, Underline};

/// WezTerm answers queries (`CSI 6n`, device attributes, window size) by
/// writing to its writer. There is no writer to give it at construction, so
/// answers are queued here and drained to the PTY by the reader's existing
/// `answer_queries`, exactly as the Alacritty adapter's events are.
struct Answers(Arc<Mutex<ScreenMeta>>);

impl Write for Answers {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let text = String::from_utf8_lossy(buf).into_owned();
        self.0
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .responses
            .push(text);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[derive(Debug, Clone, Copy)]
struct Config {
    scrollback: usize,
}

impl TerminalConfiguration for Config {
    fn color_palette(&self) -> ColorPalette {
        ColorPalette::default()
    }

    fn scrollback_size(&self) -> usize {
        self.scrollback
    }
}

pub struct WeztermEngine {
    term: Terminal,
    /// Rows the view is scrolled back from the live bottom. WezTerm's model
    /// always paints the live screen, so the offset lives here.
    view_offset: usize,
}

impl WeztermEngine {
    pub fn new(
        rows: u16,
        cols: u16,
        scrollback: usize,
        _graphics: bool,
        meta: Arc<Mutex<ScreenMeta>>,
        _images: Arc<Mutex<Vec<ImageView>>>,
    ) -> Self {
        let size = TerminalSize {
            rows: usize::from(rows.max(1)),
            cols: usize::from(cols.max(1)),
            ..Default::default()
        };
        let writer: Box<dyn Write + Send> = Box::new(Answers(meta));
        let config = Arc::new(Config { scrollback });
        Self {
            term: Terminal::new(size, config, "Berth", env!("CARGO_PKG_VERSION"), writer),
            view_offset: 0,
        }
    }

    fn geometry(&self) -> (usize, usize) {
        let size = self.term.get_size();
        (size.rows.max(1), size.cols.max(1))
    }

    /// Physical index of a visible row, honouring the scroll offset.
    fn phys_row(&self, row: u16) -> Option<usize> {
        let (rows, _) = self.geometry();
        if usize::from(row) >= rows {
            return None;
        }
        let total = self.term.screen().scrollback_rows();
        let top = total.saturating_sub(rows).saturating_sub(self.view_offset);
        let index = top + usize::from(row);
        (index < total).then_some(index)
    }

    fn with_line<R>(&self, row: u16, f: impl FnOnce(&Line) -> R) -> Option<R> {
        let phys = self.phys_row(row)?;
        let mut f = Some(f);
        let mut out = None;
        self.term.screen().with_phys_lines(phys..phys + 1, |lines| {
            if let (Some(line), Some(f)) = (lines.first(), f.take()) {
                out = Some(f(line));
            }
        });
        out
    }
}

impl TerminalEngine for WeztermEngine {
    fn process(&mut self, bytes: &[u8]) {
        self.term.advance_bytes(bytes);
    }

    fn resize(&mut self, rows: u16, cols: u16, _allow_reflow: bool) {
        let size = TerminalSize {
            rows: usize::from(rows.max(1)),
            cols: usize::from(cols.max(1)),
            ..self.term.get_size()
        };
        self.term.resize(size);
        self.view_offset = self.view_offset.min(self.scrollback_len());
    }

    fn size(&self) -> (u16, u16) {
        let (rows, cols) = self.geometry();
        (
            rows.min(usize::from(u16::MAX)) as u16,
            cols.min(usize::from(u16::MAX)) as u16,
        )
    }

    fn cursor(&self) -> (u16, u16) {
        let position = self.term.cursor_pos();
        let y = position.y.clamp(0, i64::from(u16::MAX)) as u16;
        let x = position.x.min(usize::from(u16::MAX)) as u16;
        (y, x)
    }

    fn cursor_hidden(&self) -> bool {
        matches!(self.term.cursor_pos().visibility, CursorVisibility::Hidden)
    }

    fn alternate_screen(&self) -> bool {
        self.term.is_alt_screen_active()
    }

    fn row_wrapped(&self, row: u16) -> bool {
        self.with_line(row, |line| line.last_cell_was_wrapped())
            .unwrap_or(false)
    }

    fn scrollback_len(&self) -> usize {
        let (rows, _) = self.geometry();
        self.term.screen().scrollback_rows().saturating_sub(rows)
    }

    fn scrollback(&self) -> usize {
        self.view_offset
    }

    fn set_scrollback(&mut self, rows: usize) {
        self.view_offset = rows.min(self.scrollback_len());
    }

    fn bracketed_paste(&self) -> bool {
        self.term.bracketed_paste_enabled()
    }

    fn mouse_mode(&self) -> MouseMode {
        if self.term.any_event_mouse_enabled() {
            MouseMode::Motion
        } else if self.term.button_event_mouse_enabled() {
            MouseMode::Drag
        } else if self.term.mouse_tracking_enabled() {
            MouseMode::PressRelease
        } else {
            MouseMode::Off
        }
    }

    fn mouse_encoding(&self) -> MouseEncoding {
        match self.term.get_mouse_encoding() {
            WezMouse::SGR | WezMouse::SgrPixels => MouseEncoding::Sgr,
            WezMouse::Utf8 => MouseEncoding::Utf8,
            WezMouse::X10 => MouseEncoding::X10,
        }
    }

    fn cell(&self, row: u16, col: u16) -> Option<EngineCell> {
        self.with_line(row, |line| {
            let wanted = usize::from(col);
            // A column inside a wide glyph reports that glyph, flagged as the
            // continuation, so the cell to its right paints the trailing half.
            if let Some((cell, continuation)) = locate(line, wanted) {
                let attrs = cell.attrs();
                return EngineCell {
                    contents: if continuation {
                        String::new()
                    } else {
                        cell.str().to_string()
                    },
                    fg: color_of(attrs.foreground()),
                    bg: color_of(attrs.background()),
                    bold: attrs.intensity() == Intensity::Bold,
                    dim: attrs.intensity() == Intensity::Half,
                    italic: attrs.italic(),
                    underline: attrs.underline() != Underline::None,
                    inverse: attrs.reverse(),
                    wide: !continuation && cell.width() > 1,
                    wide_continuation: continuation,
                };
            }
            EngineCell::default()
        })
    }

    fn fingerprint(&self, row: u16, col: u16) -> Option<u64> {
        self.with_line(row, |line| {
            let wanted = usize::from(col);
            let Some((cell, continuation)) = locate(line, wanted) else {
                return 0;
            };
            let mut hash = 0xcbf2_9ce4_8422_2325u64;
            let mut mix = |value: u64| {
                hash ^= value;
                hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
            };
            if !continuation {
                for byte in cell.str().as_bytes() {
                    mix(u64::from(*byte));
                }
            }
            let attrs = cell.attrs();
            let mut flags = 0u64;
            flags |= u64::from(attrs.intensity() == Intensity::Bold);
            flags |= u64::from(attrs.intensity() == Intensity::Half) << 1;
            flags |= u64::from(attrs.italic()) << 2;
            flags |= u64::from(attrs.underline() != Underline::None) << 3;
            flags |= u64::from(attrs.reverse()) << 4;
            flags |= u64::from(!continuation && cell.width() > 1) << 5;
            flags |= u64::from(continuation) << 6;
            mix(flags);
            mix(rgb_code(color_of(attrs.foreground())));
            mix(rgb_code(color_of(attrs.background())));
            hash
        })
    }

    fn contents_between(
        &self,
        start_row: u16,
        start_col: u16,
        end_row: u16,
        end_col: u16,
    ) -> String {
        if start_row > end_row {
            return String::new();
        }
        let mut out = String::new();
        for row in start_row..=end_row {
            let last = if row == end_row {
                usize::from(end_col)
            } else {
                usize::from(u16::MAX)
            };
            let first = if row == start_row {
                usize::from(start_col)
            } else {
                0
            };
            let mut line: Vec<char> = self.line_text(row).chars().collect();
            line.truncate(last.min(line.len()));
            let slice: String = line.iter().skip(first).collect();
            out.push_str(slice.trim_end());
            if row != end_row {
                out.push('\n');
            }
        }
        out
    }

    fn line_text(&self, row: u16) -> String {
        self.with_line(row, |line| {
            let mut text = String::new();
            let mut next = 0usize;
            for cell in line.visible_cells() {
                let start = cell.cell_index();
                // Pad the gap a wide glyph leaves so a column index matches the
                // display.
                for _ in next..start {
                    text.push(' ');
                }
                text.push_str(cell.str());
                next = start + cell.width().max(1);
            }
            text.trim_end().to_string()
        })
        .unwrap_or_default()
    }

    fn screen_text(&self) -> String {
        let (rows, _) = self.size();
        let mut lines: Vec<String> = (0..rows).map(|row| self.line_text(row)).collect();
        while lines.last().is_some_and(|line| line.is_empty()) {
            lines.pop();
        }
        lines.join("\n")
    }
}

/// The visible cell covering a display column, and whether that column is the
/// trailing half of a wide glyph.
fn locate<'a>(line: &'a Line, column: usize) -> Option<(wezterm_term::CellRef<'a>, bool)> {
    for cell in line.visible_cells() {
        let start = cell.cell_index();
        let width = cell.width().max(1);
        if column >= start && column < start + width {
            return Some((cell, column > start));
        }
    }
    line.get_cell(column).map(|cell| (cell, false))
}

fn color_of(color: ColorAttribute) -> Option<[u8; 3]> {
    match color {
        ColorAttribute::Default => None,
        ColorAttribute::PaletteIndex(index) => Some(crate::style::indexed_rgb(index)),
        ColorAttribute::TrueColorWithPaletteFallback(rgb, _)
        | ColorAttribute::TrueColorWithDefaultFallback(rgb) => {
            let (r, g, b, _) = rgb.to_srgb_u8();
            Some([r, g, b])
        }
    }
}

fn rgb_code(color: Option<[u8; 3]>) -> u64 {
    match color {
        None => 0,
        Some([red, green, blue]) => {
            2 | (u64::from(red) << 8) | (u64::from(green) << 16) | (u64::from(blue) << 24)
        }
    }
}

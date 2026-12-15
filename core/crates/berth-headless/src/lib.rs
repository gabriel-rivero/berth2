//! A headless Berth shell: PTYs, a VT screen, and the socket server.
//!
//! This is the first half of the Linux/Windows shell spike. It owns real
//! terminal processes and implements [`SurfaceOps`], but paints nothing: a GUI
//! shell can later reuse the same engine and add a renderer on top.
//!
//! It is also useful on its own for CI: `berth-headless` speaks the exact
//! protocol, so the end-to-end criterion (create, type, read back) runs without
//! a display or Ghostty.

pub mod attach;
pub mod cursor;
pub mod daemon;
pub mod host;
pub mod keys;
pub mod kitty;
pub mod prompt;
pub mod style;

use std::collections::HashMap;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;

use berth_core::model::NotifLevel;
use berth_core::store::Snapshot;
use berth_core::{
    AppState, CoreError, ErrorCode, Notification, PidInfo, ReadScope, Readback, SpawnRequest,
    Spawned, SurfaceOps,
};
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtyPair, PtySize, native_pty_system};

/// Scrollback kept per surface. Enough for a day of agent output; the GUI can
/// render a window into it later.
pub const DEFAULT_SCROLLBACK: usize = 10_000;

/// How much unread raw output one surface keeps for a subscriber. A shell
/// drains it every frame; this only bounds a shell that stops draining.
const MAX_OUTPUT_TAP: usize = 1 << 20;

/// One rendered character cell, with just enough styling for a GUI.
#[derive(Debug, Clone, Default)]
pub struct CellView {
    pub contents: String,
    /// `None` means the terminal default.
    pub fg: Option<[u8; 3]>,
    pub bg: Option<[u8; 3]>,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    pub inverse: bool,
    /// First half of a double-width character; the next cell is the tail.
    pub wide: bool,
    pub wide_continuation: bool,
    /// SGR 9: a line through the cell.
    pub strikethrough: bool,
    /// The SGR 4:x underline, or single when `vt100` only saw SGR 4.
    pub underline_style: style::UnderlineStyle,
    /// SGR 58 underline colour, when the program set one.
    pub underline_color: Option<[u8; 3]>,
    /// The OSC 8 hyperlink the cell belongs to.
    pub hyperlink: Option<Arc<str>>,
    /// SGR 5: the glyph blinks with the cursor phase.
    pub blink: bool,
}

/// A snapshot of the visible screen. Safe to hand to a renderer thread.
/// How an iTerm2 image asked to be sized.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Dimension {
    #[default]
    Auto,
    Cells(usize),
    Pixels(u32),
}

/// One decoded inline image, anchored to an absolute grid line.
#[derive(Clone, Debug)]
pub struct ImageView {
    pub anchor_line: usize,
    pub col: usize,
    pub width: u32,
    pub height: u32,
    pub target_width: Dimension,
    pub target_height: Dimension,
    pub pixels: Arc<Vec<u8>>,
}

/// A kitty image placed with Unicode placeholders (U+10EEEE cells).
#[derive(Clone, Debug)]
pub struct KittyImage {
    pub id: u32,
    pub width: u32,
    pub height: u32,
    pub pixels: Arc<Vec<u8>>,
}

mod csi;
pub mod engine;
mod reflow;
mod sixel;

use csi::{Csi, CsiScanner};
use cursor::CursorStyle;
use engine::{Backend, TerminalEngine};
use kitty::KittyKeyboard;
use style::{GridSnapshot, StyleState};

#[derive(Debug, Clone, Default)]
pub struct ScreenView {
    pub cols: u16,
    pub rows: u16,
    /// Zero-based `(row, col)`.
    pub cursor: (u16, u16),
    pub cursor_hidden: bool,
    /// Rows of history above the top of the view.
    pub scrollback_len: usize,
    /// How many of those rows the view is scrolled up by.
    pub scrollback: usize,
    pub bracketed_paste: bool,
    /// Mouse tracking mode the program asked for.
    pub mouse_mode: MouseMode,
    /// Wire encoding for mouse reports.
    pub mouse_encoding: MouseEncoding,
    pub cells: Vec<CellView>,
    /// Whether each visible row wraps to the next one, for rules that match
    /// across a wrapped line.
    pub wrapped: Vec<bool>,
    pub images: Vec<ImageView>,
    pub placeholders: Vec<KittyImage>,
    /// DECSET 2026: the program is holding a frame open, so a renderer should
    /// keep showing the previous one until the flag clears.
    pub is_synchronized_output_enabled: bool,
    /// Kitty keyboard protocol flags the program enabled.
    pub kitty_keyboard_flags: kitty::KittyFlags,
    /// DECSCUSR shape and blink state.
    pub cursor_style: CursorStyle,
    /// CSI ?1004: send focus in/out events.
    pub is_focus_reporting_enabled: bool,
    /// OSC 133/633 prompt marks in the visible window, oldest line first.
    pub prompt_marks: Vec<prompt::PromptMark>,
    /// Whether a full-screen program (an editor, a pager) owns the screen. Its
    /// contents are stale the moment it starts, so they are not restored.
    pub alternate_screen: bool,
}

/// How much pointer traffic the program wants. Mirrors `vt100`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MouseMode {
    #[default]
    Off,
    /// Report presses only, X10 style.
    Click,
    /// Report presses and releases.
    PressRelease,
    /// Report presses, releases and drags while a button is held.
    Drag,
    /// Report every pointer movement.
    Motion,
}

impl MouseMode {
    pub fn is_on(self) -> bool {
        self != Self::Off
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MouseEncoding {
    #[default]
    X10,
    Utf8,
    Sgr,
}

/// Terminal events that do not change the grid: title, cwd, bell, progress,
/// and clipboard requests. A shell publishes this so the UI can mirror what the
/// program in the terminal asked for.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ScreenMeta {
    /// Latest OSC 0/2 title.
    pub title: Option<String>,
    /// Latest OSC 7 working directory, as a local path.
    pub cwd: Option<String>,
    /// Monotonic count of bells (BEL, OSC body, visual bell).
    pub bells: u32,
    /// OSC 9;4 progress, `Some(None)` clears it.
    pub progress: Option<Option<f32>>,
    /// Latest OSC 52 clipboard write, already decoded.
    pub clipboard: Option<String>,
    /// Latest OSC 9 / OSC 777 desktop notification body.
    pub notification: Option<String>,
    /// Cell size in pixels, reported through XTWINOPS (`CSI 16 t`). The UI
    /// sets it on resize; zero means unknown.
    pub cell_pixels: Option<(u16, u16)>,
    /// DECSET 2026: the program brackets a frame with begin/end and asks the
    /// renderer not to paint between them.
    pub is_synchronized_output_enabled: bool,
    /// Kitty keyboard protocol flags the program enabled.
    pub kitty_keyboard_flags: kitty::KittyFlags,
    /// DECSCUSR shape and blink state.
    pub cursor_style: CursorStyle,
    /// CSI ?1004: send focus in/out events.
    pub is_focus_reporting_enabled: bool,
    /// OSC 52 read request: the selection type the program asked for. The UI
    /// must confirm before answering.
    pub clipboard_read: Option<String>,
    /// Latest OSC 7501 program status report, already parsed. Status comes
    /// from the program, so a script can report without a hook.
    pub agent_status: Option<AgentReport>,
    /// Latest OSC 7577 program-resume report, still unverified. The shell
    /// decides whether to accept it.
    pub agent_resume: Option<String>,
    /// Replies the terminal owes the program (cursor position, device
    /// attributes). The reader drains them back to the PTY.
    pub responses: Vec<String>,
}

/// One OSC 7501 status report: `\e]7501;state=blocked:app=my-agent\e\\`.
///
/// The grammar is `key=value` pairs joined by `:`, mirroring OSC 7577. An
/// unknown key is ignored so the protocol can grow without breaking us.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentReport {
    /// The state the program claims: `working`, `blocked`, `done`, `error`,
    /// `idle`. Already lowercased; never validated here.
    pub state: String,
    /// The reporting program's own name, when it sends one.
    pub app: Option<String>,
}

/// Parse the body of an OSC 7501 into an [`AgentReport`]. Returns `None` for a
/// missing `state`, so a malformed report has no effect.
fn parse_agent_status(body: &str) -> Option<AgentReport> {
    let mut state = None;
    let mut app = None;
    for pair in body.split(':') {
        let Some((key, value)) = pair.split_once('=') else {
            continue;
        };
        match key.trim() {
            "state" if !value.is_empty() => state = Some(value.trim().to_ascii_lowercase()),
            "app" if !value.is_empty() => app = Some(value.trim().to_string()),
            _ => {}
        }
    }
    Some(AgentReport { state: state?, app })
}

/// Callbacks handed to `vt100`, writing into the surface's [`ScreenMeta`].
#[derive(Clone)]
pub struct ScreenEvents {
    meta: Arc<Mutex<ScreenMeta>>,
    images: Arc<Mutex<Vec<ImageView>>>,
    graphics: bool,
    scrollback: usize,
}

impl ScreenEvents {
    pub fn new(
        meta: Arc<Mutex<ScreenMeta>>,
        images: Arc<Mutex<Vec<ImageView>>>,
        graphics: bool,
        scrollback: usize,
    ) -> Self {
        Self {
            meta,
            images,
            graphics,
            scrollback,
        }
    }
}

impl vt100::Callbacks for ScreenEvents {
    fn audible_bell(&mut self, _: &mut vt100::Screen) {
        let mut meta = lock(&self.meta);
        meta.bells = meta.bells.saturating_add(1);
    }

    fn visual_bell(&mut self, _: &mut vt100::Screen) {
        let mut meta = lock(&self.meta);
        meta.bells = meta.bells.saturating_add(1);
    }

    fn set_window_title(&mut self, _: &mut vt100::Screen, title: &[u8]) {
        lock(&self.meta).title = Some(String::from_utf8_lossy(title).into_owned());
    }

    fn copy_to_clipboard(&mut self, _: &mut vt100::Screen, _: &[u8], data: &[u8]) {
        if let Some(text) = decode_base64(data) {
            lock(&self.meta).clipboard = Some(text);
        }
    }

    fn paste_from_clipboard(&mut self, _: &mut vt100::Screen, ty: &[u8]) {
        lock(&self.meta).clipboard_read = Some(String::from_utf8_lossy(ty).into_owned());
    }

    fn unhandled_csi(
        &mut self,
        screen: &mut vt100::Screen,
        i1: Option<u8>,
        _i2: Option<u8>,
        params: &[&[u16]],
        c: char,
    ) {
        let first = params
            .first()
            .and_then(|param| param.first())
            .copied()
            .unwrap_or(0);
        let mut meta = lock(&self.meta);
        match (i1, c) {
            // Device status report: 5 is "ready", 6 is the cursor position.
            (None, 'n') => match first {
                5 => meta.responses.push("\x1b[0n".into()),
                6 => {
                    let (row, col) = screen.cursor_position();
                    meta.responses.push(format!(
                        "\x1b[{};{}R",
                        row.saturating_add(1),
                        col.saturating_add(1)
                    ));
                }
                _ => {}
            },
            // Primary and secondary device attributes.
            (None, 'c') => meta.responses.push("\x1b[?1;2c".into()),
            (Some(b'>'), 'c') => meta.responses.push("\x1b[>0;0;0c".into()),
            // XTWINOPS: 14 is the text area in pixels, 16 the cell size.
            (None, 't') => {
                if let Some((width, height)) = meta.cell_pixels {
                    let (rows, cols) = screen.size();
                    let (rows, cols) = (u32::from(rows.get()), u32::from(cols.get()));
                    match first {
                        14 => meta.responses.push(format!(
                            "\x1b[4;{};{}t",
                            u32::from(height) * rows,
                            u32::from(width) * cols
                        )),
                        16 => meta.responses.push(format!("\x1b[6;{height};{width}t")),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    fn unhandled_osc(&mut self, screen: &mut vt100::Screen, params: &[&[u8]]) {
        if self.graphics && params.first().is_some_and(|param| *param == b"1337") {
            // vte splits the OSC body on ';', and the iTerm2 metadata uses
            // those too, so put the body back together before parsing it.
            let mut payload = Vec::new();
            for (index, part) in params.iter().enumerate().skip(1) {
                if index > 1 {
                    payload.push(b';');
                }
                payload.extend_from_slice(part);
            }
            let (row, col) = screen.cursor_position();
            store_iterm_image(
                row,
                col,
                screen.scrollback_len(),
                &payload,
                &self.images,
                self.scrollback,
            );
            return;
        }
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
        let mut meta = lock(&self.meta);
        match params {
            // OSC 7: the shell reports its working directory as a file URL.
            [b"7", url] => meta.cwd = parse_file_url(&text(url)),
            // OSC 9;4: progress ("4;1;42", "4;0" clears).
            [b"9", b"4", b"0", ..] => meta.progress = Some(None),
            [b"9", b"4", _, progress] => {
                let value = text(progress).parse::<f32>().ok();
                meta.progress = Some(value.map(|value| (value / 100.0).clamp(0.0, 1.0)));
            }
            // OSC 9 and OSC 777 are desktop notifications.
            [b"9", body] => meta.notification = Some(text(body)),
            [b"777", _, body] => meta.notification = Some(text(body)),
            // OSC 7501: a program reports its own agent status, so any script
            // or CLI can appear in the sidebar without a hook.
            [b"7501", body] => {
                if let Some(report) = parse_agent_status(&text(body)) {
                    meta.agent_status = Some(report);
                }
            }
            // OSC 7577: a program reports how to resume itself. The shell
            // verifies the mac before trusting it, so keep the raw body.
            [b"7577", body] => meta.agent_resume = Some(text(body)),
            _ => {}
        }
    }
}

/// Largest image accepted in either axis, and the per-surface cache budget.
const MAX_IMAGE_AXIS: u32 = 4096;
const MAX_IMAGES: usize = 8;
const MAX_IMAGE_BYTES: usize = 32 * 1024 * 1024;

/// OSC 1337 File=... : iTerm2's inline image. The data is base64 PNG.
fn store_iterm_image(
    row: u16,
    col: u16,
    scrollback_len: usize,
    payload: &[u8],
    images: &Arc<Mutex<Vec<ImageView>>>,
    scrollback: usize,
) {
    let text = String::from_utf8_lossy(payload);
    let Some(rest) = text.strip_prefix("File=") else {
        return;
    };
    let Some((metadata, data)) = rest.split_once(':') else {
        return;
    };
    let mut inline = false;
    let mut target_width = Dimension::Auto;
    let mut target_height = Dimension::Auto;
    for pair in metadata.split(';') {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        match key {
            "inline" => inline = value == "1",
            "width" => target_width = parse_dimension(value),
            "height" => target_height = parse_dimension(value),
            _ => {}
        }
    }
    if !inline {
        return;
    }
    let Some(bytes) = decode_base64_bytes(data.as_bytes()) else {
        return;
    };
    let Some((width, height, pixels)) = decode_png(&bytes) else {
        return;
    };
    push_image(
        images,
        scrollback,
        scrollback_len + usize::from(row),
        usize::from(col),
        width,
        height,
        target_width,
        target_height,
        pixels,
    );
}

/// Store an image anchored at a screen cell and enforce the cache budget.
#[allow(clippy::too_many_arguments)]
fn push_image(
    images: &Arc<Mutex<Vec<ImageView>>>,
    scrollback: usize,
    anchor_line: usize,
    col: usize,
    width: u32,
    height: u32,
    target_width: Dimension,
    target_height: Dimension,
    pixels: Vec<u8>,
) {
    let mut list = lock(images);
    list.push(ImageView {
        anchor_line,
        col,
        width,
        height,
        target_width,
        target_height,
        pixels: Arc::new(pixels),
    });
    let oldest = anchor_line.saturating_sub(scrollback);
    list.retain(|image| image.anchor_line >= oldest);
    while list.len() > MAX_IMAGES {
        list.remove(0);
    }
    let mut total: usize = list.iter().map(|image| image.pixels.len()).sum();
    while total > MAX_IMAGE_BYTES && list.len() > 1 {
        total -= list.remove(0).pixels.len();
    }
}

fn parse_dimension(value: &str) -> Dimension {
    if let Some(pixels) = value.strip_suffix("px") {
        return pixels.parse().map(Dimension::Pixels).unwrap_or_default();
    }
    value.parse().map(Dimension::Cells).unwrap_or_default()
}

fn decode_png(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let width = reader.info().width;
    let height = reader.info().height;
    if width == 0 || height == 0 || width > MAX_IMAGE_AXIS || height > MAX_IMAGE_AXIS {
        return None;
    }
    let mut buffer = vec![0u8; reader.output_buffer_size()];
    let frame = reader.next_frame(&mut buffer).ok()?;
    let data = &buffer[..frame.buffer_size()];
    let pixels = match reader.info().color_type {
        png::ColorType::Rgba => data.to_vec(),
        png::ColorType::Rgb => data
            .chunks(3)
            .flat_map(|pixel| [pixel[0], pixel[1], pixel[2], 255])
            .collect(),
        png::ColorType::Grayscale => data
            .iter()
            .flat_map(|&gray| [gray, gray, gray, 255])
            .collect(),
        png::ColorType::GrayscaleAlpha => data
            .chunks(2)
            .flat_map(|pixel| [pixel[0], pixel[0], pixel[0], pixel[1]])
            .collect(),
        png::ColorType::Indexed => return None,
    };
    if pixels.len() != width as usize * height as usize * 4 {
        return None;
    }
    Some((width, height, pixels))
}

fn parse_file_url(url: &str) -> Option<String> {
    let rest = url.strip_prefix("file://")?;
    let path = &rest[rest.find('/')?..];
    Some(percent_decode(path))
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let (Some(high), Some(low)) = (hex(bytes[index + 1]), hex(bytes[index + 2]))
        {
            out.push(high * 16 + low);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Decode the payload of an OSC 52 clipboard write.
fn decode_base64(data: &[u8]) -> Option<String> {
    String::from_utf8(decode_base64_bytes(data)?).ok()
}

pub(crate) fn decode_base64_bytes(data: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(data.len() * 3 / 4);
    let mut accumulator = 0u32;
    let mut bits = 0u8;
    for byte in data {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            b'\r' | b'\n' | b' ' => continue,
            _ => return None,
        };
        accumulator = (accumulator << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((accumulator >> bits) as u8);
            accumulator &= (1 << bits) - 1;
        }
    }
    Some(out)
}

type Parser = Box<dyn TerminalEngine>;

/// A live PTY-backed terminal: the master handle and child control around a
/// `SurfaceState`.
struct Surface {
    /// Kept for resize and foreground-process queries.
    master: Mutex<Box<dyn MasterPty + Send>>,
    state: Arc<SurfaceState>,
    killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
    pid: u32,
    tty: String,
}

/// One surface's parser, scrollback and side channels, independent of where
/// the bytes come from. The PTY reader feeds it today; an attach client feeds
/// the same bytes over the socket and gets the same `ScreenView`.
pub struct SurfaceState {
    screen: Arc<Mutex<Parser>>,
    meta: Arc<Mutex<ScreenMeta>>,
    images: Arc<Mutex<Vec<ImageView>>>,
    kitty: Arc<Mutex<HashMap<u32, KittyImage>>>,
    style: Arc<Mutex<StyleState>>,
    prompts: Arc<Mutex<prompt::PromptMarks>>,
    /// The PTY input side. A remote client never writes through it.
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    alive: Arc<AtomicBool>,
    /// Set when the reader has drained the PTY, so the waiter can report an
    /// exit after the last bytes instead of racing them.
    reader_done: AtomicBool,
    /// Raw bytes kept while a shell has subscribed to them.
    output: Option<Arc<Mutex<Vec<u8>>>>,
    graphics: bool,
    scrollback: usize,
    backend: Backend,
    /// Side-channel state that has to survive a read boundary.
    scanner: Mutex<SideChannelScanner>,
    /// Attached clients that receive every output chunk after their snapshot.
    subscribers: Mutex<Vec<(u64, SurfaceSink)>>,
}

/// One output chunk or the child's exit, delivered to an attached client.
#[derive(Debug, Clone)]
pub enum SurfaceEvent {
    Output(Vec<u8>),
    Exit,
}

/// A receiver of `SurfaceEvent`s. The attach server turns these into socket
/// frames; a local surface has none.
pub type SurfaceSink = Arc<dyn Fn(SurfaceEvent) + Send + Sync>;

impl SurfaceState {
    /// State for a surface this process does not own: the same parser and side
    /// channels, fed by an attach stream instead of a PTY.
    pub fn client(
        backend: Backend,
        cols: u16,
        rows: u16,
        scrollback: usize,
        graphics: bool,
    ) -> Arc<Self> {
        let meta = Arc::new(Mutex::new(ScreenMeta::default()));
        let images = Arc::new(Mutex::new(Vec::new()));
        let screen = Arc::new(Mutex::new(engine::create(
            backend,
            rows,
            cols,
            scrollback,
            graphics,
            Arc::clone(&meta),
            Arc::clone(&images),
        )));
        Arc::new(Self {
            screen,
            meta,
            images,
            kitty: Arc::new(Mutex::new(HashMap::new())),
            style: Arc::new(Mutex::new(StyleState::default())),
            prompts: Arc::new(Mutex::new(prompt::PromptMarks::default())),
            writer: Arc::new(Mutex::new(Box::new(io::sink()))),
            alive: Arc::new(AtomicBool::new(true)),
            reader_done: AtomicBool::new(false),
            output: Some(Arc::new(Mutex::new(Vec::new()))),
            graphics,
            scrollback,
            backend,
            scanner: Mutex::new(SideChannelScanner::default()),
            subscribers: Mutex::new(Vec::new()),
        })
    }

    /// Feed terminal output through the parser and the side channels. One
    /// call per read; the caller answers any queued queries.
    pub fn feed(&self, bytes: &[u8]) {
        let mut scanner = lock(&self.scanner);
        scanner.feed(bytes, self);
        let subscribers = lock(&self.subscribers);
        if subscribers.is_empty() {
            return;
        }
        let chunk = bytes.to_vec();
        for (_, sink) in subscribers.iter() {
            sink(SurfaceEvent::Output(chunk.clone()));
        }
    }

    /// Snapshot the screen and start streaming, atomically with respect to the
    /// reader. `respond` runs under that lock, so a caller can write the
    /// snapshot to its socket before the first streamed chunk is queued.
    /// `subscription` lets the same client detach an earlier attach.
    pub fn attach(&self, subscription: u64, respond: impl FnOnce(&ScreenView), sink: SurfaceSink) {
        let _scan = lock(&self.scanner);
        let view = self.screen_view();
        respond(&view);
        let mut subscribers = lock(&self.subscribers);
        subscribers.retain(|(existing, _)| *existing != subscription);
        subscribers.push((subscription, sink));
    }

    /// Stop streaming to one subscription. Its sink is inert once dropped.
    pub fn detach(&self, subscription: u64) {
        lock(&self.subscribers).retain(|(existing, _)| *existing != subscription);
    }

    /// Mark the child as gone and tell attached clients once.
    pub fn mark_exited(&self) {
        if !self.alive.swap(false, Ordering::Relaxed) {
            return;
        }
        for (_, sink) in lock(&self.subscribers).iter() {
            sink(SurfaceEvent::Exit);
        }
    }

    /// Copy the non-cell state a snapshot carries: title, cwd, bell count,
    /// modes, cursor shape. Requests the old surface never answered are not
    /// replayed.
    pub fn apply_meta(&self, meta: &ScreenMeta) {
        let mut current = lock(&self.meta);
        current.title = meta.title.clone();
        current.cwd = meta.cwd.clone();
        current.bells = meta.bells;
        current.progress = meta.progress;
        current.cell_pixels = meta.cell_pixels;
        current.is_synchronized_output_enabled = meta.is_synchronized_output_enabled;
        current.kitty_keyboard_flags = meta.kitty_keyboard_flags;
        current.cursor_style = meta.cursor_style;
        current.is_focus_reporting_enabled = meta.is_focus_reporting_enabled;
    }

    /// Replace prompt marks with an attached surface's snapshot.
    pub fn restore_marks(&self, marks: &[prompt::PromptMark]) {
        lock(&self.prompts).restore(marks);
    }

    /// Every absolute visual row as plain text, oldest first, without
    /// joining wrapped rows. Used to follow prompt marks through a reflow.
    fn visual_lines(engine: &mut dyn TerminalEngine) -> Vec<String> {
        let (rows, cols) = engine.size();
        let len = engine.scrollback_len();
        let offset = engine.scrollback();
        let rows = usize::from(rows);
        let cols = usize::from(cols);
        let mut lines = vec![String::new(); len + rows];
        let mut at = 0usize;
        loop {
            engine.set_scrollback(at);
            let start = len - at.min(len);
            for row in 0..rows {
                let mut text = String::new();
                for col in 0..cols {
                    if let Some(cell) = engine.cell(row as u16, col as u16) {
                        text.push_str(&cell.contents);
                    }
                }
                if start + row < lines.len() {
                    lines[start + row] = text.trim_end().to_string();
                }
            }
            if at >= len {
                break;
            }
            at = (at + rows).min(len);
        }
        engine.set_scrollback(offset);
        lines
    }

    /// Apply a new grid size. An attached client calls this after it asks the
    /// daemon to resize, so its local parser stays in step.
    pub fn resize(&self, rows: u16, cols: u16) {
        let images_clear = lock(&self.images).is_empty();
        let (_, old_cols) = lock(&self.screen).size();
        // A column change re-wraps history, so absolute line numbers move.
        // Remember each mark's row text before the resize and match the same
        // text in the reflowed grid, in order, instead of dropping every mark.
        let marks_before: Vec<prompt::PromptMark> = if old_cols != cols {
            lock(&self.prompts).all().copied().collect()
        } else {
            Vec::new()
        };
        let lines_before = if old_cols != cols && !marks_before.is_empty() {
            let mut engine = lock(&self.screen);
            Some(Self::visual_lines(engine.as_mut()))
        } else {
            None
        };
        let mut engine = lock(&self.screen);
        engine.resize(rows, cols, images_clear);
        let lines_after = if lines_before.is_some() {
            Some(Self::visual_lines(engine.as_mut()))
        } else {
            None
        };
        drop(engine);
        lock(&self.style).clear();
        if old_cols != cols {
            if let (Some(old_lines), Some(new_lines), true) =
                (lines_before, lines_after, !marks_before.is_empty())
            {
                let mut remapped = Vec::new();
                let mut search_from = 0usize;
                for mark in marks_before {
                    let Some(old_text) = old_lines.get(mark.line) else {
                        continue;
                    };
                    let needle = old_text.trim_end();
                    if needle.is_empty() {
                        continue;
                    }
                    if let Some(offset) = new_lines
                        .iter()
                        .skip(search_from)
                        .position(|line| line.trim_end() == needle)
                    {
                        let line = search_from + offset;
                        remapped.push(prompt::PromptMark { line, ..mark });
                        search_from = line + 1;
                    }
                }
                lock(&self.prompts).restore(&remapped);
            } else {
                lock(&self.prompts).clear();
            }
        }
    }

    /// Every prompt mark, oldest line first, for a snapshot.
    pub fn marks(&self) -> Vec<prompt::PromptMark> {
        lock(&self.prompts).all().copied().collect()
    }

    /// Replay text into the parser without recording styles or marks. Used for
    /// the restored screen, which is plain text.
    pub fn process(&self, bytes: &[u8]) {
        lock(&self.screen).process(bytes);
    }

    /// Whether the reader has drained the PTY.
    pub fn reader_done(&self) -> bool {
        self.reader_done.load(Ordering::Relaxed)
    }

    /// Whether the child is still running. A dead child keeps its screen.
    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
    }

    /// Drop terminal replies a remote surface must not send. The daemon already
    /// answered the program; only the socket owner writes back.
    pub fn discard_responses(&self) {
        lock(&self.meta).responses.clear();
    }

    /// `(rows, cols)` of the grid.
    pub fn size(&self) -> (u16, u16) {
        lock(&self.screen).size()
    }

    /// Snapshot the visible screen for a renderer.
    pub fn screen_view(&self) -> ScreenView {
        let engine = lock(&self.screen);
        let (rows, cols) = engine.size();
        let cursor = engine.cursor();
        let first_line = engine.scrollback_len().saturating_sub(engine.scrollback());
        let styles = lock(&self.style);
        let mut cells = Vec::with_capacity(usize::from(rows) * usize::from(cols));
        for row in 0..rows {
            for col in 0..cols {
                let cell = engine.cell(row, col);
                cells.push(match cell {
                    Some(cell) => {
                        let extended = styles.get(first_line + usize::from(row), col);
                        let underline_style = extended
                            .map(|style| style.underline)
                            .filter(|style| *style != style::UnderlineStyle::None)
                            .unwrap_or(if cell.underline {
                                style::UnderlineStyle::Single
                            } else {
                                style::UnderlineStyle::None
                            });
                        CellView {
                            contents: cell.contents,
                            fg: cell.fg,
                            bg: cell.bg,
                            bold: cell.bold,
                            dim: cell.dim,
                            italic: cell.italic,
                            underline: cell.underline
                                || underline_style != style::UnderlineStyle::None,
                            inverse: cell.inverse,
                            wide: cell.wide,
                            wide_continuation: cell.wide_continuation,
                            strikethrough: extended.is_some_and(|style| style.strikethrough),
                            underline_style,
                            underline_color: extended.and_then(|style| style.underline_color),
                            hyperlink: extended.and_then(|style| style.hyperlink.clone()),
                            blink: extended.is_some_and(|style| style.blink),
                        }
                    }
                    None => CellView {
                        contents: " ".into(),
                        ..CellView::default()
                    },
                });
            }
        }
        let images = lock(&self.images).clone();
        let placeholders = lock(&self.kitty).values().cloned().collect();
        let (is_synchronized_output_enabled, kitty_keyboard_flags, cursor_style, focus) = {
            let meta = lock(&self.meta);
            (
                meta.is_synchronized_output_enabled,
                meta.kitty_keyboard_flags,
                meta.cursor_style,
                meta.is_focus_reporting_enabled,
            )
        };
        ScreenView {
            cols,
            rows,
            cursor,
            cursor_hidden: engine.cursor_hidden(),
            scrollback_len: engine.scrollback_len(),
            scrollback: engine.scrollback(),
            bracketed_paste: engine.bracketed_paste(),
            mouse_mode: engine.mouse_mode(),
            mouse_encoding: engine.mouse_encoding(),
            wrapped: (0..rows).map(|row| engine.row_wrapped(row)).collect(),
            cells,
            images,
            placeholders,
            is_synchronized_output_enabled,
            kitty_keyboard_flags,
            cursor_style,
            is_focus_reporting_enabled: focus,
            alternate_screen: engine.alternate_screen(),
            prompt_marks: {
                let marks = lock(&self.prompts);
                marks.visible(
                    engine.scrollback_len().saturating_sub(engine.scrollback()),
                    rows,
                )
            },
        }
    }

    /// Terminal events the grid does not carry: title, cwd, bell count, OSC
    /// progress, clipboard writes and notification requests.
    pub fn screen_meta(&self) -> ScreenMeta {
        lock(&self.meta).clone()
    }

    /// Clear the pending clipboard and notification requests after handling.
    pub fn take_screen_meta_requests(&self) -> ScreenMeta {
        let mut meta = lock(&self.meta);
        ScreenMeta {
            title: meta.title.clone(),
            cwd: meta.cwd.clone(),
            bells: meta.bells,
            progress: meta.progress,
            clipboard: meta.clipboard.take(),
            notification: meta.notification.take(),
            cell_pixels: meta.cell_pixels,
            is_synchronized_output_enabled: meta.is_synchronized_output_enabled,
            kitty_keyboard_flags: meta.kitty_keyboard_flags,
            cursor_style: meta.cursor_style,
            is_focus_reporting_enabled: meta.is_focus_reporting_enabled,
            clipboard_read: meta.clipboard_read.take(),
            agent_status: meta.agent_status.take(),
            agent_resume: meta.agent_resume.take(),
            // Replies belong to the reader, which writes them to the PTY; the
            // window must not take them or the program waits forever.
            responses: Vec::new(),
        }
    }

    /// Scroll the view up by `rows` history lines. Returns the offset actually
    /// applied, which the caller can clamp and mirror.
    pub fn set_scrollback(&self, rows: usize) -> usize {
        let mut engine = lock(&self.screen);
        engine.set_scrollback(rows);
        engine.scrollback()
    }

    /// Scroll back to the live screen.
    pub fn reset_scrollback(&self) {
        lock(&self.screen).set_scrollback(0);
    }

    /// Plain text between two cells of the visible view, used by the clipboard.
    #[allow(clippy::too_many_arguments)]
    pub fn contents_between(
        &self,
        start_row: u16,
        start_col: u16,
        end_row: u16,
        end_col: u16,
    ) -> String {
        let engine = lock(&self.screen);
        engine.contents_between(start_row, start_col, end_row, end_col)
    }

    /// The whole scrollback plus the live screen, oldest line first. Reading
    /// it walks the view once per screenful and restores the caller's offset.
    pub fn scrollback_lines(&self) -> Vec<String> {
        let mut engine = lock(&self.screen);
        let (rows, _) = engine.size();
        let rows = rows as usize;
        let len = engine.scrollback_len();
        let offset = engine.scrollback();
        let mut lines = vec![String::new(); len + rows];
        let mut at = 0;
        loop {
            engine.set_scrollback(at);
            let text = engine.screen_text();
            let start = len - at.min(len);
            for (index, line) in text.lines().enumerate().take(rows) {
                if start + index < lines.len() {
                    lines[start + index] = line.to_string();
                }
            }
            if at >= len {
                break;
            }
            at = (at + rows).min(len);
        }
        engine.set_scrollback(offset);
        while lines.last().is_some_and(|line| line.is_empty()) {
            lines.pop();
        }
        lines
    }

    /// One visible row as text, for word selection.
    pub fn line_text(&self, row: u16) -> String {
        lock(&self.screen).line_text(row)
    }

    /// Absolute lines a program marked as a prompt start, oldest first, so a
    /// window can walk them with a chord.
    pub fn prompt_lines(&self) -> Vec<usize> {
        lock(&self.prompts).prompt_lines()
    }

    /// The prompt mark on one absolute line, if there is one. A jump targets a
    /// line that is usually off screen, so the caller cannot read it from the
    /// visible window of marks the screen view carries.
    pub fn prompt_mark_at(&self, line: usize) -> Option<prompt::PromptMark> {
        lock(&self.prompts)
            .all()
            .find(|mark| mark.line == line)
            .copied()
    }

    /// Drain the raw output text that has accumulated since the last call.
    pub fn take_output(&self) -> String {
        let Some(output) = &self.output else {
            return String::new();
        };
        let mut output = lock(output);
        if output.is_empty() {
            return String::new();
        }
        let bytes = std::mem::take(&mut *output);
        String::from_utf8_lossy(&bytes).into_owned()
    }

    /// Whether this surface has any prompt mark at all.
    pub fn has_prompt_marks(&self) -> bool {
        !lock(&self.prompts).is_empty()
    }
}

/// Terminal host for a headless shell. Cheap to put behind an `Arc`; all state
/// is internally synchronised because the server calls from many threads.
/// A shell's repaint hook. Fired from the pty threads.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

/// The hook, shared with threads spawned before the shell installs it.
type SharedWaker = Arc<Mutex<Option<Waker>>>;

pub struct PtyHost {
    surfaces: Mutex<HashMap<String, Arc<Surface>>>,
    transport: Mutex<Transport>,
    scrollback: usize,
    graphics: bool,
    /// The parser/grid every new surface uses.
    backend: Backend,
    /// Program for a plain terminal surface (a spawn with no argv). Empty
    /// means the platform default. A GUI sets this from `config.json` so the
    /// user can run bash, zsh or WSL instead of PowerShell or `/bin/sh`.
    default_shell: Mutex<Vec<String>>,
    /// Fired by the read and exit threads. A GUI shell turns this into a
    /// repaint, so it never has to poll the surfaces for changes.
    waker: SharedWaker,
}

#[derive(Default)]
struct Transport {
    socket_path: Option<String>,
}

impl Default for PtyHost {
    fn default() -> Self {
        Self::new()
    }
}

impl PtyHost {
    pub fn new() -> Self {
        Self::with_scrollback(DEFAULT_SCROLLBACK)
    }

    pub fn with_scrollback(scrollback: usize) -> Self {
        Self::with_options(scrollback, true)
    }

    pub fn with_options(scrollback: usize, graphics: bool) -> Self {
        Self::with_engine(Backend::Builtin, scrollback, graphics)
    }

    /// Choose the terminal engine. An unavailable backend falls back to the
    /// builtin engine; the caller is expected to log that.
    pub fn with_engine(backend: Backend, scrollback: usize, graphics: bool) -> Self {
        let backend = if backend.implemented() {
            backend
        } else {
            Backend::Builtin
        };
        Self {
            surfaces: Mutex::new(HashMap::new()),
            transport: Mutex::new(Transport::default()),
            scrollback,
            graphics,
            backend,
            default_shell: Mutex::new(Vec::new()),
            waker: Arc::new(Mutex::new(None)),
        }
    }

    /// The engine this host actually uses.
    pub fn backend(&self) -> Backend {
        self.backend
    }

    /// Choose the program a new terminal runs. An empty list keeps the
    /// platform default. Takes effect for panes spawned after the call.
    pub fn set_default_shell(&self, argv: Vec<String>) {
        *lock(&self.default_shell) = argv;
    }

    /// Install the repaint hook. Surfaces spawned before this call still pick
    /// it up, because the threads share the slot rather than a copy of it.
    pub fn set_waker(&self, waker: Waker) {
        *lock(&self.waker) = Some(waker);
    }

    /// Inject connection details into every child so CLI and hooks can
    /// authenticate. Called once after the server picks its token.
    pub fn set_transport(&self, _token: Option<String>, socket_path: Option<String>) {
        let mut transport = lock(&self.transport);
        transport.socket_path = socket_path;
    }

    /// Number of live surfaces. Useful for diagnostics and tests.
    pub fn len(&self) -> usize {
        lock(&self.surfaces).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn surface(&self, surface_id: &str) -> Result<Arc<Surface>, CoreError> {
        lock(&self.surfaces)
            .get(surface_id)
            .cloned()
            .ok_or_else(|| CoreError::not_found(format!("no surface {surface_id}")))
    }

    fn state(&self, surface_id: &str) -> Result<Arc<SurfaceState>, CoreError> {
        Ok(Arc::clone(&self.surface(surface_id)?.state))
    }

    /// The screen state of a surface, for an attach server. Public so a daemon
    /// can snapshot and subscribe without going through the PTY.
    pub fn surface_state(&self, surface_id: &str) -> Result<Arc<SurfaceState>, CoreError> {
        self.state(surface_id)
    }

    /// `(rows, cols)` of a live surface, without building a full `ScreenView`.
    pub fn surface_size(&self, surface_id: &str) -> Result<(u16, u16), CoreError> {
        Ok(self.state(surface_id)?.size())
    }

    /// Scrollback depth new surfaces get, and the capacity a client's parser
    /// should mirror.
    pub fn scrollback_capacity(&self) -> usize {
        self.scrollback
    }

    /// Every live surface as `(id, pid, rows, cols, alive)`, for a daemon's
    /// `list` verb.
    pub fn surface_list(&self) -> Vec<(String, u32, u16, u16, bool)> {
        let surfaces = lock(&self.surfaces);
        surfaces
            .iter()
            .map(|(id, surface)| {
                let (rows, cols) = surface.state.size();
                (
                    id.clone(),
                    surface.pid,
                    rows,
                    cols,
                    surface.state.is_alive(),
                )
            })
            .collect()
    }

    /// Snapshot the visible screen for a renderer. The headless protocol only
    /// needs text, but a GUI wants per-cell colors and the cursor.
    pub fn screen_view(&self, surface_id: &str) -> Result<ScreenView, CoreError> {
        Ok(self.state(surface_id)?.screen_view())
    }

    /// Terminal events the grid does not carry: title, cwd, bell count, OSC
    /// progress, clipboard writes and notification requests.
    pub fn screen_meta(&self, surface_id: &str) -> Result<ScreenMeta, CoreError> {
        Ok(self.state(surface_id)?.screen_meta())
    }

    /// Clear the pending clipboard and notification requests after handling.
    pub fn take_screen_meta_requests(&self, surface_id: &str) -> Result<ScreenMeta, CoreError> {
        Ok(self.state(surface_id)?.take_screen_meta_requests())
    }

    /// Scroll the view up by `rows` history lines. Returns the offset actually
    /// applied, which the caller can clamp and mirror.
    pub fn set_scrollback(&self, surface_id: &str, rows: usize) -> Result<usize, CoreError> {
        Ok(self.state(surface_id)?.set_scrollback(rows))
    }

    /// Scroll back to the live screen.
    pub fn reset_scrollback(&self, surface_id: &str) -> Result<(), CoreError> {
        self.state(surface_id)?.reset_scrollback();
        Ok(())
    }

    /// Whether the child process is still running. A dead PTY keeps its last
    /// screen so the window can show the final output.
    pub fn is_alive(&self, surface_id: &str) -> bool {
        lock(&self.surfaces)
            .get(surface_id)
            .map(|surface| surface.state.is_alive())
            .unwrap_or(false)
    }

    /// Whether the program asked for focus in/out events (CSI ?1004).
    pub fn is_focus_reporting(&self, surface_id: &str) -> Result<bool, CoreError> {
        Ok(self
            .state(surface_id)?
            .screen_meta()
            .is_focus_reporting_enabled)
    }

    /// The DECSCUSR style the program selected.
    pub fn cursor_style(&self, surface_id: &str) -> Result<CursorStyle, CoreError> {
        Ok(self.state(surface_id)?.screen_meta().cursor_style)
    }

    /// Plain text between two cells of the visible view, used by the clipboard.
    #[allow(clippy::too_many_arguments)]
    pub fn contents_between(
        &self,
        surface_id: &str,
        start_row: u16,
        start_col: u16,
        end_row: u16,
        end_col: u16,
    ) -> Result<String, CoreError> {
        Ok(self
            .state(surface_id)?
            .contents_between(start_row, start_col, end_row, end_col))
    }

    /// The whole scrollback plus the live screen, oldest line first. Reading
    /// it walks the view once per screenful and restores the caller's offset.
    pub fn scrollback_lines(&self, surface_id: &str) -> Result<Vec<String>, CoreError> {
        Ok(self.state(surface_id)?.scrollback_lines())
    }

    /// One visible row as text, for word selection.
    pub fn line_text(&self, surface_id: &str, row: u16) -> Result<String, CoreError> {
        Ok(self.state(surface_id)?.line_text(row))
    }

    /// Absolute lines a program marked as a prompt start, oldest first, so a
    /// window can walk them with a chord.
    pub fn prompt_lines(&self, surface_id: &str) -> Result<Vec<usize>, CoreError> {
        Ok(self.state(surface_id)?.prompt_lines())
    }

    /// The prompt mark on one absolute line, if there is one. A jump targets a
    /// line that is usually off screen, so the caller cannot read it from the
    /// visible window of marks the screen view carries.
    pub fn prompt_mark_at(
        &self,
        surface_id: &str,
        line: usize,
    ) -> Result<Option<prompt::PromptMark>, CoreError> {
        Ok(self.state(surface_id)?.prompt_mark_at(line))
    }

    /// Drain the raw output text that has accumulated since the last call.
    /// Empty when nothing has arrived, which is the common case: a shell only
    /// calls this when it is logging.
    pub fn take_output(&self, surface_id: &str) -> Result<String, CoreError> {
        Ok(self.state(surface_id)?.take_output())
    }

    /// Whether this surface has any prompt mark at all. Cheap enough for a
    /// window to poll every tick to decide whether to show the gutter.
    pub fn has_prompt_marks(&self, surface_id: &str) -> Result<bool, CoreError> {
        Ok(self.state(surface_id)?.has_prompt_marks())
    }
}

impl SurfaceOps for PtyHost {
    fn spawn(&self, req: SpawnRequest) -> Result<Spawned, CoreError> {
        // The core mints the id and passes it in the environment, like the
        // macOS shell expects.
        let surface_id = req
            .env
            .iter()
            .find(|(key, _)| key == "BERTH_SURFACE_ID")
            .map(|(_, value)| value.clone())
            .ok_or_else(|| CoreError::internal("spawn request is missing BERTH_SURFACE_ID"))?;

        if let Some(existing) = lock(&self.surfaces).get(&surface_id).cloned() {
            if existing.state.is_alive() {
                let (cols, rows) = existing
                    .master
                    .lock()
                    .ok()
                    .and_then(|master| master.get_size().ok())
                    .map(|size| (size.cols, size.rows))
                    .unwrap_or((80, 24));
                return Ok(Spawned {
                    pid: existing.pid,
                    tty: existing.tty.clone(),
                    cols,
                    rows,
                });
            }
            // The child is gone. A restore that adopts this id needs a live
            // terminal, so replace the corpse instead of reporting its pid.
            lock(&self.surfaces).remove(&surface_id);
        }

        let rows = req.rows.max(1);
        let cols = req.cols.max(1);
        let pair = native_pty_system()
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|error| CoreError::internal(format!("openpty: {error}")))?;
        let PtyPair { slave, master } = pair;

        let shell = lock(&self.default_shell).clone();
        let mut command = if !req.argv.is_empty() {
            let mut command = CommandBuilder::new(&req.argv[0]);
            command.args(&req.argv[1..]);
            command
        } else if !shell.is_empty() {
            let mut command = CommandBuilder::new(&shell[0]);
            command.args(&shell[1..]);
            command
        } else {
            CommandBuilder::new_default_prog()
        };
        if let Some(cwd) = req.cwd.as_deref().filter(|cwd| !cwd.is_empty()) {
            command.cwd(cwd);
        }
        if command.get_env("TERM").is_none() {
            command.env("TERM", "xterm-256color");
        }
        for (key, value) in &req.env {
            command.env(key, value);
        }
        {
            let transport = lock(&self.transport);
            if let Some(path) = &transport.socket_path {
                command.env("BERTH_SOCKET_PATH", path);
            }
        }

        let child = slave
            .spawn_command(command)
            .map_err(|error| CoreError::internal(format!("spawn: {error}")))?;
        drop(slave);

        let pid = child.process_id().unwrap_or(0);
        #[cfg(unix)]
        let tty = master
            .tty_name()
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_default();
        #[cfg(not(unix))]
        let tty = String::new();

        let reader = master
            .try_clone_reader()
            .map_err(|error| CoreError::internal(format!("pty reader: {error}")))?;
        let writer =
            Arc::new(Mutex::new(master.take_writer().map_err(|error| {
                CoreError::internal(format!("pty writer: {error}"))
            })?));
        let killer = child.clone_killer();

        let meta = Arc::new(Mutex::new(ScreenMeta::default()));
        let images = Arc::new(Mutex::new(Vec::new()));
        let kitty = Arc::new(Mutex::new(HashMap::new()));
        let style = Arc::new(Mutex::new(StyleState::default()));
        let prompts = Arc::new(Mutex::new(prompt::PromptMarks::default()));
        let output = Arc::new(Mutex::new(Vec::new()));
        let screen = Arc::new(Mutex::new(engine::create(
            self.backend,
            rows,
            cols,
            self.scrollback,
            self.graphics,
            Arc::clone(&meta),
            Arc::clone(&images),
        )));
        // Replay a restored screen before the program writes anything, so the
        // pane shows what it was left on and the shell's first prompt pushes it
        // up into scrollback. The text is plain, so no escapes are involved.
        if let Some(text) = req.restore_text.as_deref().filter(|t| !t.is_empty()) {
            lock(&screen).process(text.as_bytes());
        }
        let alive = Arc::new(AtomicBool::new(true));
        let state = SurfaceState {
            screen,
            meta,
            images,
            kitty,
            style,
            prompts,
            writer: Arc::clone(&writer),
            alive: Arc::clone(&alive),
            reader_done: AtomicBool::new(false),
            output: Some(Arc::clone(&output)),
            graphics: self.graphics,
            scrollback: self.scrollback,
            backend: self.backend,
            scanner: Mutex::new(SideChannelScanner::default()),
            subscribers: Mutex::new(Vec::new()),
        };
        let state = Arc::new(state);

        spawn_reader(reader, Arc::clone(&state), Arc::clone(&self.waker));
        spawn_waiter(child, Arc::clone(&state), Arc::clone(&self.waker));

        let surface = Arc::new(Surface {
            master: Mutex::new(master),
            state,
            killer: Mutex::new(killer),
            pid,
            tty: tty.clone(),
        });
        lock(&self.surfaces).insert(surface_id, surface);

        Ok(Spawned {
            pid,
            tty,
            cols,
            rows,
        })
    }

    fn send_text(&self, surface_id: &str, text: &str) -> Result<(), CoreError> {
        self.write_bytes(surface_id, text.as_bytes())
    }

    fn send_key(&self, surface_id: &str, key: &str, mods: &[String]) -> Result<(), CoreError> {
        self.send_key_event(surface_id, &keys::KeyInput::press(key, mods))
    }

    fn read_text(
        &self,
        surface_id: &str,
        scope: ReadScope,
        max_bytes: usize,
    ) -> Result<Readback, CoreError> {
        let surface = self.surface(surface_id)?;
        let mut engine = lock(&surface.state.screen);
        let text = match scope {
            ReadScope::Screen => engine.screen_text(),
            ReadScope::Scrollback => {
                let offset = engine.scrollback();
                engine.set_scrollback(usize::MAX);
                let text = engine.screen_text();
                engine.set_scrollback(offset);
                text
            }
        };
        Ok(truncate(text, max_bytes))
    }

    fn close(&self, surface_id: &str) -> Result<(), CoreError> {
        let Some(surface) = lock(&self.surfaces).remove(surface_id) else {
            return Ok(());
        };
        surface.state.mark_exited();
        if let Ok(mut killer) = surface.killer.lock() {
            let _ = killer.kill();
        }
        Ok(())
    }

    fn focus(&self, _surface_id: &str) -> Result<(), CoreError> {
        // Headless: focus is a UI concern.
        Ok(())
    }

    fn resize(&self, surface_id: &str, cols: u16, rows: u16) -> Result<(), CoreError> {
        self.resize_pixels(surface_id, cols, rows, None)
    }

    fn resize_pixels(
        &self,
        surface_id: &str,
        cols: u16,
        rows: u16,
        pixels: Option<(u32, u32)>,
    ) -> Result<(), CoreError> {
        if cols == 0 || rows == 0 {
            return Err(CoreError::new(
                ErrorCode::BadRequest,
                "terminal size must be at least 1x1",
            ));
        }
        let surface = self.surface(surface_id)?;
        let master = lock(&surface.master);
        let (pixel_width, pixel_height) = pixels.unwrap_or((0, 0));
        master
            .resize(PtySize {
                rows,
                cols,
                pixel_width: pixel_width.min(u32::from(u16::MAX)) as u16,
                pixel_height: pixel_height.min(u32::from(u16::MAX)) as u16,
            })
            .map_err(|error| CoreError::internal(format!("resize: {error}")))?;
        surface.state.resize(rows, cols);
        if let Some((pixel_width, pixel_height)) = pixels {
            let width = (pixel_width / u32::from(cols)).min(u32::from(u16::MAX)) as u16;
            let height = (pixel_height / u32::from(rows)).min(u32::from(u16::MAX)) as u16;
            lock(&surface.state.meta).cell_pixels = Some((width, height));
        }
        Ok(())
    }

    fn pid_info(&self, surface_id: &str) -> Result<PidInfo, CoreError> {
        let surface = self.surface(surface_id)?;
        if !surface.state.is_alive() {
            return Ok(PidInfo::default());
        }

        #[cfg(unix)]
        let pid = {
            let master = lock(&surface.master);
            master
                .as_raw_fd()
                .and_then(|fd| {
                    // The pty master reports the foreground process group of
                    // the slave, which is what passive agent detection wants.
                    let pgrp = unsafe { libc::tcgetpgrp(fd) };
                    (pgrp > 0).then_some(pgrp as u32)
                })
                .unwrap_or(surface.pid)
        };
        #[cfg(not(unix))]
        let pid = surface.pid;

        if pid == 0 {
            return Ok(PidInfo::default());
        }
        Ok(PidInfo {
            pid: Some(pid),
            comm: process_comm(pid),
            argv: process_argv(pid),
        })
    }

    fn notify_os(&self, notification: &Notification) -> Result<(), CoreError> {
        // No UI to notify. A daemon logs; a GUI shell replaces this.
        let level = match notification.level {
            NotifLevel::Info => "info",
            NotifLevel::NeedsInput => "needs_input",
            NotifLevel::Error => "error",
        };
        eprintln!(
            "berth: notification [{level}] {}: {}",
            notification.title, notification.body
        );
        Ok(())
    }
}

impl PtyHost {
    /// Send one key event, encoded with the kitty flags the program enabled.
    pub fn send_key_event(
        &self,
        surface_id: &str,
        input: &keys::KeyInput<'_>,
    ) -> Result<(), CoreError> {
        let flags = lock(&self.state(surface_id)?.meta).kitty_keyboard_flags;
        let bytes = keys::encode_with_flags(input, flags);
        if bytes.is_empty() {
            return Ok(());
        }
        self.write_bytes(surface_id, &bytes)
    }

    /// Write raw bytes to a surface, for input the key encoder does not model
    /// (mouse reports).
    pub fn send_bytes(&self, surface_id: &str, bytes: &[u8]) -> Result<(), CoreError> {
        self.write_bytes(surface_id, bytes)
    }

    fn write_bytes(&self, surface_id: &str, bytes: &[u8]) -> Result<(), CoreError> {
        let surface = self.surface(surface_id)?;
        let mut writer = lock(&surface.state.writer);
        writer
            .write_all(bytes)
            .and_then(|_| writer.flush())
            .map_err(|error| CoreError::internal(format!("write: {error}")))
    }
}

/// Signal the shell that a surface changed. Called from the reader, so it runs
/// once per read and must stay cheap; the shell coalesces the burst.
fn notify(waker: &SharedWaker) {
    let waker = lock(waker).clone();
    if let Some(waker) = waker {
        waker();
    }
}

/// The per-surface state a reader touches. It lives in `SurfaceState`, so a
/// remote attach client can feed the same bytes and see the same screen.
fn spawn_reader(mut reader: Box<dyn Read + Send>, state: Arc<SurfaceState>, waker: SharedWaker) {
    let _ = thread::Builder::new()
        .name("berth-pty-reader".into())
        .spawn(move || {
            let mut buffer = [0u8; 16 * 1024];
            loop {
                match reader.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(n) => {
                        state.feed(&buffer[..n]);
                        answer_queries(&state.meta, &state.writer);
                        notify(&waker);
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
            state.reader_done.store(true, Ordering::Relaxed);
            state.mark_exited();
            notify(&waker);
        });
}

fn spawn_waiter(
    mut child: Box<dyn portable_pty::Child + Send + Sync>,
    state: Arc<SurfaceState>,
    waker: SharedWaker,
) {
    let _ = thread::Builder::new()
        .name("berth-pty-wait".into())
        .spawn(move || {
            let _ = child.wait();
            // Give the reader a moment to drain the final bytes. A ConPTY can
            // keep its read pipe open after the child exits, so waiting for EOF
            // alone would never report the exit there.
            for _ in 0..50 {
                if state.reader_done() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            state.mark_exited();
            notify(&waker);
        });
}

/// Send the replies the parser queued, so a program waiting for a cursor
/// position or a device-attributes answer can continue.
fn answer_queries(meta: &Arc<Mutex<ScreenMeta>>, writer: &Arc<Mutex<Box<dyn Write + Send>>>) {
    let replies = std::mem::take(&mut lock(meta).responses);
    if replies.is_empty() {
        return;
    }
    let mut writer = lock(writer);
    for reply in replies {
        let _ = writer.write_all(reply.as_bytes());
    }
    let _ = writer.flush();
}

fn truncate(text: String, max_bytes: usize) -> Readback {
    if max_bytes == 0 || text.len() <= max_bytes {
        return Readback {
            text,
            truncated: false,
        };
    }
    let mut end = max_bytes;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    Readback {
        text: text[..end].to_string(),
        truncated: true,
    }
}

#[cfg(target_os = "linux")]
fn process_comm(pid: u32) -> Option<String> {
    fs::read_to_string(format!("/proc/{pid}/comm"))
        .ok()
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
}

/// macOS has no `/proc`. `libproc` answers without forking, which matters: the
/// passive detector asks once a second for every surface without an agent.
#[cfg(target_os = "macos")]
fn process_comm(pid: u32) -> Option<String> {
    let mut buffer = [0u8; 256];
    // SAFETY: the buffer is valid for its stated length and pid is an int.
    let length = unsafe {
        libc::proc_name(
            pid as libc::c_int,
            buffer.as_mut_ptr().cast(),
            buffer.len() as u32,
        )
    };
    if length <= 0 {
        return None;
    }
    let length = (length as usize).min(buffer.len());
    let text = String::from_utf8_lossy(&buffer[..length])
        .trim()
        .to_string();
    Some(text).filter(|text| !text.is_empty())
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn process_comm(_pid: u32) -> Option<String> {
    None
}

#[cfg(target_os = "linux")]
fn process_argv(pid: u32) -> Vec<String> {
    fs::read(format!("/proc/{pid}/cmdline"))
        .map(|bytes| {
            bytes
                .split(|byte| *byte == 0)
                .filter(|part| !part.is_empty())
                .map(|part| String::from_utf8_lossy(part).into_owned())
                .collect()
        })
        .unwrap_or_default()
}

/// The kernel keeps the original argv after the executable path. One
/// `sysctl(KERN_PROCARGS2)` is much cheaper than forking `ps` per surface.
#[cfg(target_os = "macos")]
fn process_argv(pid: u32) -> Vec<String> {
    let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid as libc::c_int];
    let mut size: libc::size_t = 0;
    // SAFETY: `sysctl` writes only the size into `size` for a null buffer, and
    // the second call fills a buffer of exactly that size.
    unsafe {
        if libc::sysctl(
            mib.as_mut_ptr(),
            mib.len() as u32,
            std::ptr::null_mut(),
            &mut size,
            std::ptr::null_mut(),
            0,
        ) != 0
            || size == 0
            || size > 1 << 20
        {
            return Vec::new();
        }
    }
    let mut buffer = vec![0u8; size];
    // SAFETY: the buffer is valid for `size` bytes and `size` is updated in
    // place.
    let result = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            mib.len() as u32,
            buffer.as_mut_ptr().cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if result != 0 || size < 4 {
        return Vec::new();
    }
    buffer.truncate(size);
    let argc = i32::from_ne_bytes([buffer[0], buffer[1], buffer[2], buffer[3]]).max(0) as usize;
    let mut index = 4;
    while index < buffer.len() && buffer[index] != 0 {
        index += 1;
    }
    while index < buffer.len() && buffer[index] == 0 {
        index += 1;
    }
    let mut args = Vec::new();
    while args.len() < argc && index < buffer.len() {
        let start = index;
        while index < buffer.len() && buffer[index] != 0 {
            index += 1;
        }
        if start == index {
            break;
        }
        args.push(String::from_utf8_lossy(&buffer[start..index]).into_owned());
        index += 1;
    }
    args
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn process_argv(_pid: u32) -> Vec<String> {
    Vec::new()
}

// ---- session persistence ------------------------------------------------

/// The snapshot path the headless shell owns.
pub fn session_path() -> PathBuf {
    berth_core::paths::snapshot_path()
}

/// Journal beside the session snapshot, the same file the macOS shell keeps.
pub fn journal_path() -> PathBuf {
    berth_core::paths::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("journal.ndjson")
}

/// Write the current session snapshot atomically, 0600 on Unix, and append it
/// to the crash journal.
pub fn save_session(state: &Arc<Mutex<AppState>>) -> io::Result<PathBuf> {
    let snapshot = lock(state).snapshot();
    let path = session_path();
    let bytes = serde_json::to_vec_pretty(&snapshot)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    write_atomic(&path, &bytes)?;
    if let Some(dir) = path.parent() {
        let _ = append_journal_in(dir, &snapshot);
    }
    Ok(path)
}

// ---- saved layouts ------------------------------------------------------

/// Where `layout.save` writes. A hand-editable file beside the session, so a
/// layout survives the process and can be shared, not just the session.
pub fn layouts_path() -> PathBuf {
    berth_core::paths::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("layouts.json")
}

/// The layouts file's shape. A version is recorded so a later change can
/// migrate instead of guessing at the meaning of the fields.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct LayoutsFile {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub layouts: std::collections::BTreeMap<String, berth_core::launch::SavedLayout>,
}

pub const LAYOUTS_VERSION: u32 = 1;

/// Load the saved layouts, with the problem when the file could not be read.
///
/// A missing file is simply empty. A corrupt file is *not* rewritten: the
/// caller keeps the error, so the user's file stays on disk to repair and the
/// next save is the last good state, not a truncated one.
pub fn load_layouts() -> (
    std::collections::BTreeMap<String, berth_core::launch::SavedLayout>,
    Option<String>,
) {
    load_layouts_in(&layouts_path())
}

pub fn load_layouts_in(
    path: &Path,
) -> (
    std::collections::BTreeMap<String, berth_core::launch::SavedLayout>,
    Option<String>,
) {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Default::default(),
        Err(error) => {
            return (
                Default::default(),
                Some(format!("{}: {error}", path.display())),
            );
        }
    };
    match serde_json::from_str::<LayoutsFile>(&text) {
        Ok(file) => (file.layouts, None),
        Err(error) => (
            Default::default(),
            Some(format!("{} is not a layouts file: {error}", path.display())),
        ),
    }
}

/// Write the layouts atomically, 0600 on Unix. The directory is created, so a
/// first save after a fresh install works.
pub fn save_layouts(
    layouts: &std::collections::BTreeMap<String, berth_core::launch::SavedLayout>,
) -> io::Result<PathBuf> {
    let path = layouts_path();
    let file = LayoutsFile {
        version: LAYOUTS_VERSION,
        layouts: layouts.clone(),
    };
    let bytes = serde_json::to_vec_pretty(&file)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    write_atomic(&path, &bytes)?;
    Ok(path)
}

/// Journals kept before the oldest is dropped.
const JOURNAL_LINES: usize = 5;

/// Append one snapshot to `journal.ndjson` in `dir`, keeping the last few so a
/// crash can be recovered without unbounded growth.
pub fn append_journal_in(dir: &Path, snapshot: &Snapshot) -> io::Result<()> {
    let line = berth_core::store::JournalLine {
        ts_ms: berth_core::time::now_ms(),
        op: "snapshot".to_string(),
        data: serde_json::to_value(snapshot)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?,
    };
    let text = serde_json::to_string(&line)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let path = dir.join("journal.ndjson");
    {
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)?;
        file.write_all(text.as_bytes())?;
        file.write_all(b"\n")?;
    }
    trim_journal(&path)
}

fn trim_journal(path: &Path) -> io::Result<()> {
    let text = fs::read_to_string(path)?;
    let lines: Vec<&str> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    if lines.len() <= JOURNAL_LINES {
        return Ok(());
    }
    let tail = lines[lines.len() - JOURNAL_LINES..].join("\n");
    write_atomic(path, format!("{tail}\n").as_bytes())
}

/// The newest valid snapshot in the journal, if any.
pub fn newest_journal_snapshot_in(dir: &Path) -> io::Result<Option<Snapshot>> {
    let path = dir.join("journal.ndjson");
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut newest: Option<Snapshot> = None;
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        let Ok(entry) = serde_json::from_str::<berth_core::store::JournalLine>(line) else {
            continue;
        };
        if entry.op != "snapshot" {
            continue;
        }
        let Ok(snapshot) = serde_json::from_value::<Snapshot>(entry.data) else {
            continue;
        };
        if newest
            .as_ref()
            .is_none_or(|current| snapshot.saved_ms > current.saved_ms)
        {
            newest = Some(snapshot);
        }
    }
    Ok(newest)
}

/// Delete the journal after a clean quit, like the macOS shell.
pub fn clear_journal() -> io::Result<()> {
    match fs::remove_file(journal_path()) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// How a shell resumes agents at boot.
#[derive(Clone, Debug, Default)]
pub struct RestorePolicy {
    /// Replay the saved launch command's extra flags.
    pub keep_launch_flags: bool,
    /// Start a restored Claude session with permissions bypassed.
    pub claude_bypass_permissions: bool,
    /// Extra arguments per provider, applied on every resume.
    pub resume_args: Vec<(String, Vec<String>)>,
}

/// Restore the newest session: the snapshot, or a newer journal entry left by a
/// crash. A corrupt snapshot is reported, not deleted.
pub fn restore_session(
    state: &Arc<Mutex<AppState>>,
    ops: &dyn SurfaceOps,
) -> Result<usize, CoreError> {
    restore_session_with(
        state,
        ops,
        RestorePolicy {
            keep_launch_flags: true,
            ..RestorePolicy::default()
        },
    )
}

/// Restore with the shell's resume policy. `keep_launch_flags` replays saved
/// flags, and `claude_bypass_permissions` appends the bypass mode to a Claude
/// resume without persisting it into the saved payload.
pub fn restore_session_with(
    state: &Arc<Mutex<AppState>>,
    ops: &dyn SurfaceOps,
    policy: RestorePolicy,
) -> Result<usize, CoreError> {
    let path = session_path();
    let directory = path.parent().unwrap_or_else(|| Path::new("."));
    let from_file = match fs::read(&path) {
        Ok(bytes) => Some(serde_json::from_slice::<Snapshot>(&bytes).map_err(|error| {
            CoreError::new(
                ErrorCode::BadRequest,
                format!("parse {}: {error}", path.display()),
            )
        })?),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => {
            return Err(CoreError::internal(format!(
                "read {}: {error}",
                path.display()
            )));
        }
    };
    let from_journal = newest_journal_snapshot_in(directory).unwrap_or(None);
    let snapshot = match (from_file, from_journal) {
        (Some(file), Some(journal)) => {
            if journal.saved_ms > file.saved_ms {
                journal
            } else {
                file
            }
        }
        (Some(file), None) => file,
        (None, Some(journal)) => journal,
        (None, None) => return Ok(0),
    };
    let extra = |provider: &str| -> Vec<String> {
        let mut args = policy
            .resume_args
            .iter()
            .find(|(name, _)| name == provider)
            .map(|(_, args)| args.clone())
            .unwrap_or_default();
        if policy.claude_bypass_permissions && provider == "claude-code" {
            args.push("--permission-mode".into());
            args.push("bypassPermissions".into());
        }
        args
    };
    let mut state = lock(state);
    berth_core::store::restore_with(&mut state, snapshot, ops, policy.keep_launch_flags, &extra)
}

fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temp = path.with_extension(format!("tmp-{}", std::process::id()));

    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    #[cfg(not(unix))]
    {
        let mut file = fs::File::create(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }

    // Windows' rename refuses to replace an existing file.
    #[cfg(windows)]
    let _ = fs::remove_file(path);
    fs::rename(&temp, path)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Map a vt100 color to the GUI's 8-bit RGB palette.
fn ansi_rgb(color: vt100::Color) -> Option<[u8; 3]> {
    match color {
        vt100::Color::Default => None,
        vt100::Color::Rgb(r, g, b) => Some([r, g, b]),
        vt100::Color::Idx(index) => Some(style::indexed_rgb(index)),
    }
}

#[cfg(test)]
mod meta_tests {
    use super::*;

    /// The concrete builtin parser, for tests that exercise vt100 callbacks
    /// directly rather than through the engine seam.
    type VtParser = vt100::Parser<ScreenEvents>;

    fn parser() -> (Arc<Mutex<ScreenMeta>>, VtParser) {
        let meta = Arc::new(Mutex::new(ScreenMeta::default()));
        let images = Arc::new(Mutex::new(Vec::new()));
        let events = ScreenEvents::new(Arc::clone(&meta), Arc::clone(&images), true, 10_000);
        let parser = VtParser::new_with_callbacks(
            std::num::NonZeroU16::new(24).unwrap(),
            std::num::NonZeroU16::new(80).unwrap(),
            100,
            events,
        );
        (meta, parser)
    }

    fn parser_with_images() -> (Arc<Mutex<Vec<ImageView>>>, VtParser) {
        let meta = Arc::new(Mutex::new(ScreenMeta::default()));
        let images = Arc::new(Mutex::new(Vec::new()));
        let events = ScreenEvents::new(
            Arc::clone(&meta),
            Arc::clone(&images),
            true,
            DEFAULT_SCROLLBACK,
        );
        let parser = VtParser::new_with_callbacks(
            std::num::NonZeroU16::new(24).unwrap(),
            std::num::NonZeroU16::new(80).unwrap(),
            DEFAULT_SCROLLBACK,
            events,
        );
        (images, parser)
    }

    struct ScannerFixture {
        meta: Arc<Mutex<ScreenMeta>>,
        images: Arc<Mutex<Vec<ImageView>>>,
        screen: Arc<Mutex<Box<dyn TerminalEngine>>>,
        kitty: Arc<Mutex<HashMap<u32, KittyImage>>>,
        style: Arc<Mutex<StyleState>>,
        prompts: Arc<Mutex<prompt::PromptMarks>>,
    }

    impl ScannerFixture {
        fn new() -> Self {
            let meta = Arc::new(Mutex::new(ScreenMeta::default()));
            let images = Arc::new(Mutex::new(Vec::new()));
            let screen = Arc::new(Mutex::new(engine::create(
                Backend::Builtin,
                24,
                80,
                DEFAULT_SCROLLBACK,
                true,
                Arc::clone(&meta),
                Arc::clone(&images),
            )));
            Self {
                meta,
                images,
                screen,
                kitty: Arc::new(Mutex::new(HashMap::new())),
                style: Arc::new(Mutex::new(StyleState::default())),
                prompts: Arc::new(Mutex::new(prompt::PromptMarks::default())),
            }
        }

        fn feed(&self, scanner: &mut SideChannelScanner, bytes: &[u8]) {
            scanner.feed(bytes, &self.share());
        }

        fn is_synchronized_output_enabled(&self) -> bool {
            lock(&self.meta).is_synchronized_output_enabled
        }

        fn kitty_flags(&self) -> kitty::KittyFlags {
            lock(&self.meta).kitty_keyboard_flags
        }

        fn cursor_style(&self) -> CursorStyle {
            lock(&self.meta).cursor_style
        }

        fn is_focus_reporting(&self) -> bool {
            lock(&self.meta).is_focus_reporting_enabled
        }

        fn clipboard_read(&self) -> Option<String> {
            lock(&self.meta).clipboard_read.clone()
        }

        /// The prompt marks recorded so far, as `(line, kind, status)`.
        fn prompt_marks(&self) -> Vec<(usize, prompt::PromptKind, Option<i32>)> {
            lock(&self.prompts)
                .all()
                .map(|mark| (mark.line, mark.kind, mark.status))
                .collect()
        }

        fn share(&self) -> SurfaceState {
            SurfaceState {
                screen: Arc::clone(&self.screen),
                alive: Arc::new(AtomicBool::new(true)),
                reader_done: AtomicBool::new(false),
                writer: Arc::new(Mutex::new(Box::new(io::sink()))),
                meta: Arc::clone(&self.meta),
                images: Arc::clone(&self.images),
                kitty: Arc::clone(&self.kitty),
                style: Arc::clone(&self.style),
                prompts: Arc::clone(&self.prompts),
                output: None,
                graphics: true,
                scrollback: DEFAULT_SCROLLBACK,
                backend: Backend::Builtin,
                scanner: Mutex::new(SideChannelScanner::default()),
                subscribers: Mutex::new(Vec::new()),
            }
        }
    }

    #[test]
    fn given_bytes_fed_to_a_detached_state_then_the_screen_view_matches_a_pty_surface() {
        let fixture = ScannerFixture::new();
        let state = fixture.share();
        state.feed(b"hello\x1b[31m world");
        let view = state.screen_view();
        let text: String = view
            .cells
            .chunks(usize::from(view.cols))
            .map(|row| {
                row.iter()
                    .map(|cell| cell.contents.as_str())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.starts_with("hello world"), "{text}");
        assert_eq!(view.cells[6].fg, Some([215, 95, 95]));
        assert_eq!(view.cursor, (0, 11));
    }

    #[test]
    fn given_a_kitty_apc_split_across_reads_then_the_image_is_stored() {
        let fixture = ScannerFixture::new();
        let data = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
        let mut scanner = SideChannelScanner::default();
        fixture.feed(&mut scanner, b"\x1b_Gq=2,a=T,U=1,f=100,i=7;");
        fixture.feed(&mut scanner, format!("{data}\x1b\\").as_bytes());
        let store = fixture.kitty.lock().unwrap();
        let image = store.get(&7).expect("image 7");
        assert_eq!((image.width, image.height), (1, 1));
        assert_eq!(image.pixels.len(), 4);
    }

    #[test]
    fn given_text_before_a_split_escape_then_the_text_is_not_held_back() {
        let fixture = ScannerFixture::new();
        let mut scanner = SideChannelScanner::default();
        fixture.feed(&mut scanner, b"before\x1b");
        let text = lock(&fixture.screen).screen_text();
        assert!(text.starts_with("before"), "held back: {text}");
        fixture.feed(&mut scanner, b"[31mafter");
        let text = lock(&fixture.screen).screen_text();
        assert!(text.starts_with("beforeafter"), "{text}");
    }

    #[test]
    fn given_a_kitty_capability_query_then_it_is_answered_ok() {
        let fixture = ScannerFixture::new();
        let mut scanner = SideChannelScanner::default();
        fixture.feed(
            &mut scanner,
            b"\x1b_Gi=278941603,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\",
        );
        assert_eq!(
            lock(&fixture.meta).responses,
            vec!["\x1b_Gi=278941603;OK\x1b\\".to_string()]
        );
    }

    #[test]
    fn given_a_shared_memory_query_then_it_is_reported_unsupported() {
        let fixture = ScannerFixture::new();
        let mut scanner = SideChannelScanner::default();
        fixture.feed(
            &mut scanner,
            b"\x1b_Gi=916472805,s=1,v=1,a=q,t=s,f=24,S=3;L3RtcC94\x1b\\",
        );
        assert_eq!(
            lock(&fixture.meta).responses,
            vec!["\x1b_Gi=916472805;ENOTSUPPORTED\x1b\\".to_string()]
        );
    }

    #[test]
    fn given_a_sixel_dcs_then_the_image_is_stored_at_the_cursor() {
        let fixture = ScannerFixture::new();
        let mut scanner = SideChannelScanner::default();
        fixture.feed(&mut scanner, b"\x1bP0;0;0q\"1;1;2;6#0;2;100;0;0#0~~\x1b\\");
        let images = fixture.images.lock().unwrap();
        assert_eq!(images.len(), 1);
        assert_eq!((images[0].width, images[0].height), (2, 6));
        assert_eq!(&images[0].pixels[0..4], &[255, 0, 0, 255]);
        assert_eq!((images[0].anchor_line, images[0].col), (0, 0));
    }

    #[test]
    fn given_a_sixel_dcs_split_across_reads_then_the_image_is_stored() {
        let fixture = ScannerFixture::new();
        let mut scanner = SideChannelScanner::default();
        fixture.feed(&mut scanner, b"\x1bPq#0;2;0;0;100#0");
        assert!(fixture.images.lock().unwrap().is_empty());
        fixture.feed(&mut scanner, b"~~\x1b");
        fixture.feed(&mut scanner, b"\\");
        let images = fixture.images.lock().unwrap();
        assert_eq!(images.len(), 1);
        assert_eq!((images[0].width, images[0].height), (2, 6));
    }

    #[test]
    fn given_a_non_sixel_dcs_then_no_image_is_stored() {
        let fixture = ScannerFixture::new();
        let mut scanner = SideChannelScanner::default();
        fixture.feed(&mut scanner, b"\x1bP$q q\x1b\\");
        assert!(fixture.images.lock().unwrap().is_empty());
    }

    #[test]
    fn given_synchronized_output_begins_then_the_flag_is_set() {
        let fixture = ScannerFixture::new();
        let mut scanner = SideChannelScanner::default();
        fixture.feed(&mut scanner, b"before\x1b[?2026hafter");
        assert!(fixture.is_synchronized_output_enabled());
        // The sequence still reaches vt100, so the text around it renders.
        let text = lock(&fixture.screen).screen_text();
        assert!(text.starts_with("beforeafter"), "{text}");
    }

    #[test]
    fn given_synchronized_output_ends_then_the_flag_clears() {
        let fixture = ScannerFixture::new();
        let mut scanner = SideChannelScanner::default();
        fixture.feed(&mut scanner, b"\x1b[?2026h");
        assert!(fixture.is_synchronized_output_enabled());
        fixture.feed(&mut scanner, b"\x1b[?2026l");
        assert!(!fixture.is_synchronized_output_enabled());
    }

    #[test]
    fn given_synchronized_output_split_across_reads_then_it_is_still_observed() {
        let fixture = ScannerFixture::new();
        let mut scanner = SideChannelScanner::default();
        fixture.feed(&mut scanner, b"\x1b[?20");
        assert!(!fixture.is_synchronized_output_enabled());
        fixture.feed(&mut scanner, b"26h");
        assert!(fixture.is_synchronized_output_enabled());
    }

    #[test]
    fn given_other_private_modes_then_synchronized_output_is_untouched() {
        let fixture = ScannerFixture::new();
        let mut scanner = SideChannelScanner::default();
        fixture.feed(&mut scanner, b"\x1b[?25l\x1b[?1049h\x1b[?25h");
        assert!(!fixture.is_synchronized_output_enabled());
    }

    #[test]
    fn given_synchronized_output_among_other_modes_then_it_is_observed() {
        let fixture = ScannerFixture::new();
        let mut scanner = SideChannelScanner::default();
        fixture.feed(&mut scanner, b"\x1b[?1;2026;25h");
        assert!(fixture.is_synchronized_output_enabled());
    }

    #[test]
    fn given_a_kitty_flag_push_then_the_current_flags_are_exposed() {
        let fixture = ScannerFixture::new();
        let mut scanner = SideChannelScanner::default();
        fixture.feed(&mut scanner, b"\x1b[>5u");
        assert_eq!(fixture.kitty_flags().bits(), 5);
        fixture.feed(&mut scanner, b"\x1b[<u");
        assert_eq!(fixture.kitty_flags().bits(), 0);
    }

    #[test]
    fn given_a_kitty_set_then_only_the_named_flags_change() {
        let fixture = ScannerFixture::new();
        let mut scanner = SideChannelScanner::default();
        fixture.feed(&mut scanner, b"\x1b[=1;1u");
        assert_eq!(fixture.kitty_flags().bits(), 1);
        fixture.feed(&mut scanner, b"\x1b[=2;2u");
        assert_eq!(fixture.kitty_flags().bits(), 3);
        fixture.feed(&mut scanner, b"\x1b[=1;3u");
        assert_eq!(fixture.kitty_flags().bits(), 2);
    }

    #[test]
    fn given_a_kitty_query_then_the_current_flags_are_written_back() {
        let fixture = ScannerFixture::new();
        let mut scanner = SideChannelScanner::default();
        fixture.feed(&mut scanner, b"\x1b[>13u\x1b[?u");
        assert_eq!(lock(&fixture.meta).responses, vec!["\x1b[?13u".to_string()]);
    }

    #[test]
    fn given_decscusr_then_the_cursor_style_changes() {
        let fixture = ScannerFixture::new();
        let mut scanner = SideChannelScanner::default();
        fixture.feed(&mut scanner, b"\x1b[4 q");
        assert_eq!(
            fixture.cursor_style(),
            CursorStyle {
                shape: cursor::CursorShape::Underline,
                blinks: false
            }
        );
        fixture.feed(&mut scanner, b"\x1b[6 q");
        assert_eq!(
            fixture.cursor_style(),
            CursorStyle {
                shape: cursor::CursorShape::Bar,
                blinks: false
            }
        );
        fixture.feed(&mut scanner, b"\x1b[ q");
        assert_eq!(
            fixture.cursor_style(),
            CursorStyle {
                shape: cursor::CursorShape::Block,
                blinks: true
            }
        );
    }

    #[test]
    fn given_focus_reporting_mode_then_it_is_recorded() {
        let fixture = ScannerFixture::new();
        let mut scanner = SideChannelScanner::default();
        fixture.feed(&mut scanner, b"\x1b[?1004h");
        assert!(fixture.is_focus_reporting());
        fixture.feed(&mut scanner, b"\x1b[?1004l");
        assert!(!fixture.is_focus_reporting());
    }

    #[test]
    fn given_an_osc52_read_then_the_request_is_recorded() {
        let fixture = ScannerFixture::new();
        let mut scanner = SideChannelScanner::default();
        fixture.feed(&mut scanner, b"\x1b]52;c;?\x07");
        assert_eq!(fixture.clipboard_read().as_deref(), Some("c"));
    }

    #[test]
    fn given_a_prompt_and_a_command_then_each_mark_lands_on_its_own_line() {
        let fixture = ScannerFixture::new();
        let mut scanner = SideChannelScanner::default();
        fixture.feed(&mut scanner, b"\x1b]133;A\x07$ ");
        fixture.feed(&mut scanner, b"\x1b]133;B\x07");
        fixture.feed(&mut scanner, b"\r\ntrue");
        fixture.feed(&mut scanner, b"\x1b]133;C\x07");
        fixture.feed(&mut scanner, b"\x1b]133;D;0\x07");
        assert_eq!(
            fixture.prompt_marks(),
            vec![
                (0, prompt::PromptKind::Prompt, None),
                (1, prompt::PromptKind::CommandStart, None),
            ]
        );
    }

    #[test]
    fn given_a_column_resize_then_prompt_marks_follow_their_reflowed_line() {
        let fixture = ScannerFixture::new();
        let mut scanner = SideChannelScanner::default();
        let long = "a".repeat(100);
        fixture.feed(&mut scanner, format!("{long}\r\n").as_bytes());
        fixture.feed(&mut scanner, b"\x1b]133;A\x07$ ");
        let before = fixture.prompt_marks();
        assert_eq!(before.len(), 1);
        let old_line = before[0].0;
        let state = fixture.share();
        state.resize(24, 40);
        let after = state.prompt_lines();
        assert_eq!(after.len(), 1, "the mark was dropped on resize");
        assert!(
            after[0] > old_line,
            "the prompt did not move down as the long line wrapped: {} -> {}",
            old_line,
            after[0]
        );
        let view = state.screen_view();
        let visible_row = after[0] - view.scrollback_len;
        assert_eq!(state.line_text(visible_row as u16).trim_end(), "$");
    }

    #[test]
    fn given_two_identical_prompt_lines_then_reflow_keeps_both_marks_apart() {
        let fixture = ScannerFixture::new();
        let mut scanner = SideChannelScanner::default();
        let long = "a".repeat(100);
        fixture.feed(&mut scanner, format!("{long}\r\n").as_bytes());
        fixture.feed(&mut scanner, b"\x1b]133;A\x07$ \r\n");
        fixture.feed(&mut scanner, b"\x1b]133;A\x07$ ");
        let before = fixture.prompt_marks();
        assert_eq!(before.len(), 2);
        let state = fixture.share();
        state.resize(24, 40);
        let after: Vec<usize> = {
            let marks = lock(&state.prompts);
            marks.prompt_lines()
        };
        assert_eq!(after.len(), 2, "a prompt mark was lost on resize");
        assert_ne!(
            after[0], after[1],
            "identical prompts collapsed onto one line"
        );
    }

    #[test]
    fn given_a_timed_command_then_the_view_carries_the_duration() {
        let fixture = ScannerFixture::new();
        let mut scanner = SideChannelScanner::default();
        fixture.feed(&mut scanner, b"\x1b]133;A\x07$ sleep 2\r\n");
        fixture.feed(&mut scanner, b"\x1b]133;C\x07");
        fixture.feed(&mut scanner, b"\x1b]133;D;0\x07");
        fixture.feed(&mut scanner, b"\x1b]133;A\x07$ ");
        let marks = lock(&fixture.prompts);
        let timed: Vec<_> = marks
            .all()
            .filter(|mark| mark.kind == prompt::PromptKind::Prompt)
            .map(|mark| (mark.line, mark.status, mark.duration_ms))
            .collect();
        let duration = timed[1].2.expect("the reader timed the command");
        assert_eq!(timed[0].2, None);
        assert_eq!(timed[1].1, Some(0));
        // The shell reported no duration, so the reader measured C -> D.
        assert!(
            duration < 60_000,
            "implausible measured duration: {duration}"
        );
    }

    #[test]
    fn given_a_terminated_command_and_a_new_prompt_then_the_prompt_carries_the_status() {
        let fixture = ScannerFixture::new();
        let mut scanner = SideChannelScanner::default();
        fixture.feed(&mut scanner, b"\x1b]133;A\x07$ false\r\n");
        fixture.feed(&mut scanner, b"\x1b]133;C\x07error\r\n");
        fixture.feed(&mut scanner, b"\x1b]133;D;1\x07");
        fixture.feed(&mut scanner, b"\x1b]133;A\x07$ ");
        assert_eq!(
            fixture.prompt_marks(),
            vec![
                (0, prompt::PromptKind::Prompt, None),
                (1, prompt::PromptKind::CommandStart, None),
                (2, prompt::PromptKind::Prompt, Some(1)),
            ]
        );
    }

    #[test]
    fn given_a_prompt_emitted_on_the_command_output_line_then_the_row_is_a_prompt() {
        let fixture = ScannerFixture::new();
        let mut scanner = SideChannelScanner::default();
        fixture.feed(&mut scanner, b"\x1b]133;A\x07$ true\r\ndone");
        fixture.feed(&mut scanner, b"\x1b]133;D;0\x07");
        fixture.feed(&mut scanner, b"\x1b]133;A\x07$ ");
        let marks = fixture.prompt_marks();
        assert_eq!(marks[1], (1, prompt::PromptKind::Prompt, Some(0)));
    }

    #[test]
    fn given_an_osc_633_mark_split_across_reads_then_it_still_records() {
        let fixture = ScannerFixture::new();
        let mut scanner = SideChannelScanner::default();
        fixture.feed(&mut scanner, b"\x1b]633;D;12");
        fixture.feed(&mut scanner, b"\x07\x1b]633;A\x07");
        assert_eq!(
            fixture.prompt_marks(),
            vec![(0, prompt::PromptKind::Prompt, Some(12))]
        );
    }

    #[test]
    fn given_a_mark_while_scrolled_back_then_older_marks_are_not_pruned() {
        let fixture = ScannerFixture::new();
        let mut scanner = SideChannelScanner::default();
        fixture.feed(&mut scanner, b"\x1b]133;A\x07$ one\r\n");
        // Fill the 24-row screen so the earliest prompt is real history.
        for _ in 0..30 {
            fixture.feed(&mut scanner, b"output\r\n");
        }
        fixture.feed(&mut scanner, b"\x1b]133;D;0\x07\x1b]133;A\x07$ two");
        assert!(
            lock(&fixture.screen).scrollback_len() > 0,
            "no history built"
        );
        // The user scrolls back while a command runs, then it finishes and the
        // shell paints a new prompt. Pruning is bounded by the scrollback
        // capacity, not by the view offset, or the older mark would vanish.
        lock(&fixture.screen).set_scrollback(5);
        fixture.feed(&mut scanner, b"\r\n\x1b]133;D;0\x07\x1b]133;A\x07$ three");
        let marks = fixture.prompt_marks();
        assert!(
            marks
                .iter()
                .any(|(line, kind, _)| *line == 0 && *kind == prompt::PromptKind::Prompt),
            "a mark while scrolled back pruned the earliest prompt: {marks:?}"
        );
    }

    #[test]
    fn given_an_alternate_screen_program_then_prompt_marks_are_not_recorded() {
        let fixture = ScannerFixture::new();
        let mut scanner = SideChannelScanner::default();
        fixture.feed(&mut scanner, b"\x1b[?1049h\x1b]133;A\x07$ ");
        assert!(fixture.prompt_marks().is_empty());
    }

    #[test]
    fn given_the_alternate_screen_then_its_keyboard_stack_is_separate() {
        let fixture = ScannerFixture::new();
        let mut scanner = SideChannelScanner::default();
        fixture.feed(&mut scanner, b"\x1b[>1u\x1b[?1049h");
        assert_eq!(fixture.kitty_flags().bits(), 0);
        fixture.feed(&mut scanner, b"\x1b[>2u");
        assert_eq!(fixture.kitty_flags().bits(), 2);
        fixture.feed(&mut scanner, b"\x1b[?1049l");
        assert_eq!(fixture.kitty_flags().bits(), 1);
    }

    #[test]
    fn given_an_extended_underline_then_it_is_recorded_on_the_text() {
        let fixture = ScannerFixture::new();
        let mut scanner = SideChannelScanner::default();
        fixture.feed(&mut scanner, b"\x1b[4:3;58;5;196mab");
        let style = lock(&fixture.style);
        let cell = style.get(0, 0).expect("styled cell");
        assert_eq!(cell.underline, style::UnderlineStyle::Curly);
        assert_eq!(cell.underline_color, Some(style::indexed_rgb(196)));
        assert!(style.get(0, 1).is_some());
        assert!(style.get(0, 2).is_none());
    }

    #[test]
    fn given_text_before_a_style_then_only_the_later_cells_carry_it() {
        let fixture = ScannerFixture::new();
        let mut scanner = SideChannelScanner::default();
        fixture.feed(&mut scanner, b"ab\x1b[9mcd");
        let style = lock(&fixture.style);
        assert!(style.get(0, 0).is_none());
        assert!(style.get(0, 2).is_some_and(|cell| cell.strikethrough));
        assert!(style.get(0, 3).is_some_and(|cell| cell.strikethrough));
    }

    #[test]
    fn given_a_reset_then_the_next_text_loses_the_style() {
        let fixture = ScannerFixture::new();
        let mut scanner = SideChannelScanner::default();
        fixture.feed(&mut scanner, b"\x1b[4:1ma\x1b[0mb");
        let style = lock(&fixture.style);
        assert_eq!(
            style.get(0, 0).map(|cell| cell.underline),
            Some(style::UnderlineStyle::Single)
        );
        assert!(style.get(0, 1).is_none());
    }

    #[test]
    fn given_an_osc8_hyperlink_then_it_spans_the_text_until_it_closes() {
        let fixture = ScannerFixture::new();
        let mut scanner = SideChannelScanner::default();
        fixture.feed(
            &mut scanner,
            b"\x1b]8;;https://example.com\x1b\\ab\x1b]8;;\x1b\\cd",
        );
        let style = lock(&fixture.style);
        assert_eq!(
            style.get(0, 0).and_then(|cell| cell.hyperlink.as_deref()),
            Some("https://example.com")
        );
        assert_eq!(
            style.get(0, 1).and_then(|cell| cell.hyperlink.as_deref()),
            Some("https://example.com")
        );
        assert!(style.get(0, 2).is_none());
    }

    #[test]
    fn given_a_colour_index_nine_then_strikethrough_is_not_set() {
        let fixture = ScannerFixture::new();
        let mut scanner = SideChannelScanner::default();
        fixture.feed(&mut scanner, b"\x1b[38;5;9mab");
        let style = lock(&fixture.style);
        assert!(style.get(0, 0).is_none_or(|cell| !cell.strikethrough));
    }

    #[test]
    fn given_blink_then_the_cell_carries_it() {
        let fixture = ScannerFixture::new();
        let mut scanner = SideChannelScanner::default();
        fixture.feed(&mut scanner, b"\x1b[5mab");
        assert!(
            lock(&fixture.style)
                .get(0, 0)
                .is_some_and(|style| style.blink)
        );
        fixture.feed(&mut scanner, b"\x1b[25m\x1b[1;1Hab");
        assert!(
            lock(&fixture.style)
                .get(0, 0)
                .is_none_or(|style| !style.blink)
        );
    }

    #[test]
    fn given_the_same_text_rewritten_then_the_extended_style_is_replaced() {
        let fixture = ScannerFixture::new();
        let mut scanner = SideChannelScanner::default();
        fixture.feed(&mut scanner, b"\x1b[9mab");
        assert!(
            lock(&fixture.style)
                .get(0, 0)
                .is_some_and(|style| style.strikethrough)
        );
        fixture.feed(&mut scanner, b"\x1b[0m\rab");
        assert!(lock(&fixture.style).get(0, 0).is_none());
    }

    #[test]
    fn given_a_cursor_move_then_the_rewritten_text_replaces_the_style() {
        let fixture = ScannerFixture::new();
        let mut scanner = SideChannelScanner::default();
        fixture.feed(&mut scanner, b"\x1b[9mab");
        assert!(
            lock(&fixture.style)
                .get(0, 0)
                .is_some_and(|style| style.strikethrough)
        );
        fixture.feed(&mut scanner, b"\x1b[0m\x1b[1;1Hab");
        assert!(lock(&fixture.style).get(0, 0).is_none());
    }

    #[test]
    fn given_the_alternate_screen_then_styles_do_not_leak_between_screens() {
        let fixture = ScannerFixture::new();
        let mut scanner = SideChannelScanner::default();
        fixture.feed(&mut scanner, b"\x1b[4:1ma\x1b[?1049h\x1b[4:3mb");
        assert_eq!(
            lock(&fixture.style).get(0, 0).map(|cell| cell.underline),
            Some(style::UnderlineStyle::Curly)
        );
        fixture.feed(&mut scanner, b"\x1b[?1049l");
        assert_eq!(
            lock(&fixture.style).get(0, 0).map(|cell| cell.underline),
            Some(style::UnderlineStyle::Single)
        );
    }

    #[test]
    fn given_a_known_cell_size_when_xtwinops_asks_then_it_is_reported() {
        let meta = Arc::new(Mutex::new(ScreenMeta::default()));
        let images = Arc::new(Mutex::new(Vec::new()));
        let events = ScreenEvents::new(Arc::clone(&meta), images, true, DEFAULT_SCROLLBACK);
        let mut parser = VtParser::new_with_callbacks(
            std::num::NonZeroU16::new(24).unwrap(),
            std::num::NonZeroU16::new(80).unwrap(),
            DEFAULT_SCROLLBACK,
            events,
        );
        lock(&meta).cell_pixels = Some((10, 20));
        parser.process(b"\x1b[16t");
        assert_eq!(lock(&meta).responses, vec!["\x1b[6;20;10t".to_string()]);
    }

    #[test]
    fn given_an_iterm2_inline_png_then_the_image_is_stored_at_the_cursor() {
        // 1x1 PNG, base64.
        let data = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
        let (images, mut parser) = parser_with_images();
        parser.process(format!("\x1b]1337;File=inline=1;width=2:{data}\x07").as_bytes());
        let list = images.lock().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!((list[0].width, list[0].height), (1, 1));
        assert_eq!(list[0].target_width, Dimension::Cells(2));
        assert_eq!((list[0].anchor_line, list[0].col), (0, 0));
        assert_eq!(list[0].pixels.len(), 4);
    }

    #[test]
    fn given_malformed_or_non_inline_iterm2_then_nothing_is_stored() {
        let (images, mut parser) = parser_with_images();
        parser.process(b"\x1b]1337;File=inline=0:AAAA\x07");
        parser.process(b"\x1b]1337;File=inline=1:not-base64!\x07");
        assert!(images.lock().unwrap().is_empty());
    }

    #[test]
    fn given_an_osc_title_when_parsed_then_meta_records_it() {
        let (meta, mut parser) = parser();
        parser.process(b"\x1b]2;build: cargo test\x07");
        assert_eq!(lock(&meta).title.as_deref(), Some("build: cargo test"));
    }

    #[test]
    fn given_an_osc_7_url_when_parsed_then_the_cwd_is_decoded() {
        let (meta, mut parser) = parser();
        parser.process(b"\x1b]7;file://host/home/me/proj%20x\x07");
        assert_eq!(lock(&meta).cwd.as_deref(), Some("/home/me/proj x"));
    }

    #[test]
    fn given_osc_progress_when_parsed_then_it_is_a_fraction_and_can_clear() {
        let (meta, mut parser) = parser();
        parser.process(b"\x1b]9;4;1;42\x07");
        assert_eq!(lock(&meta).progress, Some(Some(0.42)));
        parser.process(b"\x1b]9;4;0\x07");
        assert_eq!(lock(&meta).progress, Some(None));
    }

    #[test]
    fn given_a_bell_when_parsed_then_the_count_rises() {
        let (meta, mut parser) = parser();
        parser.process(b"\x07\x07");
        assert_eq!(lock(&meta).bells, 2);
    }

    #[test]
    fn given_an_osc_52_copy_when_parsed_then_the_text_is_decoded() {
        let (meta, mut parser) = parser();
        parser.process(b"\x1b]52;c;aGVsbG8=\x07");
        assert_eq!(lock(&meta).clipboard.as_deref(), Some("hello"));
    }

    #[test]
    fn given_a_desktop_notification_when_parsed_then_it_is_recorded() {
        let (meta, mut parser) = parser();
        parser.process(b"\x1b]9;build finished\x07");
        assert_eq!(lock(&meta).notification.as_deref(), Some("build finished"));
    }

    #[test]
    fn given_an_osc_7501_when_parsed_then_the_status_and_app_are_recorded() {
        let (meta, mut parser) = parser();
        parser.process(b"\x1b]7501;state=blocked:app=my-agent\x07");
        let report = lock(&meta).agent_status.clone().expect("a report");
        assert_eq!(report.state, "blocked");
        assert_eq!(report.app.as_deref(), Some("my-agent"));
    }

    #[test]
    fn given_an_osc_7501_without_an_app_then_only_the_state_is_kept() {
        let (meta, mut parser) = parser();
        parser.process(b"\x1b]7501;state=working\x07");
        let report = lock(&meta).agent_status.clone().expect("a report");
        assert_eq!(report.state, "working");
        assert_eq!(report.app, None);
    }

    #[test]
    fn given_an_osc_7501_in_capitals_then_the_state_is_lowercased() {
        let (meta, mut parser) = parser();
        parser.process(b"\x1b]7501;state=DONE\x07");
        assert_eq!(lock(&meta).agent_status.clone().unwrap().state, "done");
    }

    #[test]
    fn given_a_malformed_osc_7501_then_nothing_is_recorded() {
        let (meta, mut parser) = parser();
        parser.process(b"\x1b]7501;app=my-agent\x07");
        assert_eq!(lock(&meta).agent_status, None);
        parser.process(b"\x1b]7501;garbage\x07");
        assert_eq!(lock(&meta).agent_status, None);
    }

    #[test]
    fn given_an_osc_7577_then_the_raw_body_is_kept_for_the_shell_to_verify() {
        let (meta, mut parser) = parser();
        parser.process(b"\x1b]7577;pid=1:time=2:argv=bnZpbQ==\x07");
        assert_eq!(
            lock(&meta).agent_resume.as_deref(),
            Some("pid=1:time=2:argv=bnZpbQ==")
        );
    }

    #[test]
    fn given_a_wide_character_when_rendered_then_it_is_marked_and_has_a_tail() {
        let (_, mut parser) = parser();
        parser.process("日本語".as_bytes());
        let screen = parser.screen();
        assert!(screen.cell(0, 0).unwrap().is_wide());
        assert!(screen.cell(0, 1).unwrap().is_wide_continuation());
    }

    #[test]
    fn given_a_cursor_position_query_when_parsed_then_a_report_is_queued() {
        let (meta, mut parser) = parser();
        parser.process(b"\x1b[6n");
        let responses = &lock(&meta).responses;
        assert_eq!(responses.len(), 1);
        assert!(responses[0].starts_with("\x1b["), "{}", responses[0]);
        assert!(responses[0].ends_with('R'), "{}", responses[0]);
        assert_eq!(responses[0], "\x1b[1;1R");
    }

    #[test]
    fn given_a_device_attributes_query_when_parsed_then_a_vt100_reply_is_queued() {
        let (meta, mut parser) = parser();
        parser.process(b"\x1b[c");
        assert_eq!(lock(&meta).responses, vec!["\x1b[?1;2c".to_string()]);
        parser.process(b"\x1b[>c");
        assert_eq!(
            lock(&meta).responses.last().map(String::as_str),
            Some("\x1b[>0;0;0c")
        );
    }

    #[test]
    fn given_a_percent_encoded_url_when_decoded_then_utf8_survives() {
        assert_eq!(percent_decode("/caf%C3%A9"), "/café");
    }
}

#[cfg(test)]
mod layouts_tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "berth-layouts-{tag}-{}-{}",
            std::process::id(),
            berth_core::time::now_ms()
        ));
        fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    fn layout(name: &str) -> berth_core::launch::SavedLayout {
        let mut cwd = std::collections::BTreeMap::new();
        cwd.insert("pane_1".to_string(), "/tmp".to_string());
        berth_core::launch::SavedLayout {
            name: name.to_string(),
            root: berth_core::model::PaneNode::leaf("pane_1"),
            cwd,
            argv: Default::default(),
            env: Default::default(),
            tabs: Default::default(),
            active_tab: Default::default(),
            saved_ms: 7,
        }
    }

    #[test]
    fn given_a_saved_layout_when_written_then_the_next_load_returns_it() {
        let dir = temp_dir("roundtrip");
        let path = dir.join("layouts.json");
        let mut layouts = std::collections::BTreeMap::new();
        layouts.insert("two-up".to_string(), layout("two-up"));
        let serialised = LayoutsFile {
            version: LAYOUTS_VERSION,
            layouts: layouts.clone(),
        };
        fs::write(&path, serde_json::to_string_pretty(&serialised).unwrap()).unwrap();
        let (loaded, problem) = load_layouts_in(&path);
        assert!(problem.is_none(), "{problem:?}");
        assert_eq!(loaded, layouts);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn given_a_missing_file_then_the_load_is_empty_and_not_an_error() {
        let dir = temp_dir("missing");
        let (loaded, problem) = load_layouts_in(&dir.join("layouts.json"));
        assert!(loaded.is_empty());
        assert!(problem.is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn given_a_corrupt_file_then_it_is_reported_and_left_on_disk() {
        let dir = temp_dir("corrupt");
        let path = dir.join("layouts.json");
        fs::write(&path, "{not json").unwrap();
        let (loaded, problem) = load_layouts_in(&path);
        assert!(loaded.is_empty());
        assert!(problem.is_some(), "a corrupt file must be reported");
        // Last good on error: the user's file is still there to repair.
        assert_eq!(fs::read_to_string(&path).unwrap(), "{not json");
        let _ = fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod journal_tests {
    use super::*;
    use berth_core::NullOps;

    fn snapshot(state: &AppState) -> Snapshot {
        state.snapshot()
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "berth-journal-{tag}-{}-{}",
            std::process::id(),
            berth_core::time::now_ms()
        ));
        fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn given_a_saved_snapshot_when_appended_then_the_journal_returns_it() {
        let dir = temp_dir("append");
        let state = Arc::new(Mutex::new(AppState::default()));
        lock(&state)
            .create_workspace(Some("one"), None, None, &NullOps)
            .unwrap();
        let snapshot = snapshot(&lock(&state));
        append_journal_in(&dir, &snapshot).unwrap();
        let newest = newest_journal_snapshot_in(&dir)
            .unwrap()
            .expect("journal entry");
        assert_eq!(newest.workspaces.len(), 1);
        assert_eq!(newest.saved_ms, snapshot.saved_ms);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn given_more_than_five_entries_when_appended_then_only_the_last_five_survive() {
        let dir = temp_dir("trim");
        let state = Arc::new(Mutex::new(AppState::default()));
        lock(&state)
            .create_workspace(Some("one"), None, None, &NullOps)
            .unwrap();
        let snapshot = snapshot(&lock(&state));
        for _ in 0..8 {
            append_journal_in(&dir, &snapshot).unwrap();
        }
        let text = fs::read_to_string(dir.join("journal.ndjson")).unwrap();
        assert_eq!(text.lines().count(), JOURNAL_LINES);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn given_a_corrupt_line_when_read_then_it_is_skipped() {
        let dir = temp_dir("corrupt");
        let state = Arc::new(Mutex::new(AppState::default()));
        lock(&state)
            .create_workspace(Some("one"), None, None, &NullOps)
            .unwrap();
        append_journal_in(&dir, &snapshot(&lock(&state))).unwrap();
        let path = dir.join("journal.ndjson");
        let mut text = fs::read_to_string(&path).unwrap();
        text.push_str("not json\n");
        fs::write(&path, text).unwrap();
        assert!(newest_journal_snapshot_in(&dir).unwrap().is_some());
        let _ = fs::remove_dir_all(&dir);
    }
}

/// Splits a PTY read into text (fed to vt100), kitty APC sequences and sixel
/// DCS sequences (fed to the image store), and CSI sequences whose private
/// modes the VT parser drops. The state survives chunk boundaries.
#[derive(Default)]
struct SideChannelScanner {
    normal: Vec<u8>,
    capture: Option<Capture>,
    capture_esc: bool,
    capture_overflow: bool,
    csi: CsiScanner,
    csi_start: Option<usize>,
    split_csi: bool,
    keyboard: KittyKeyboard,
    esc: bool,
    pending: KittyPending,
}

enum Capture {
    Apc(Vec<u8>),
    Dcs(Vec<u8>),
    Osc(Vec<u8>),
}

/// Images are bounded by the same byte budget as the store; a sequence past
/// this is dropped rather than buffered without limit.
const MAX_SEQUENCE_BYTES: usize = 8 * 1024 * 1024;

/// A kitty transmission split across APC chunks: the control data of the first
/// chunk and the base64 payload accumulated so far.
#[derive(Default)]
struct KittyPending {
    control: Option<String>,
    data: Vec<u8>,
}

impl SideChannelScanner {
    fn feed(&mut self, chunk: &[u8], share: &SurfaceState) {
        for &byte in chunk {
            if self.capture.is_some() {
                let mut complete = false;
                let is_osc = matches!(self.capture, Some(Capture::Osc(_)));
                {
                    let buffer = match self.capture.as_mut().expect("capture") {
                        Capture::Apc(buffer) => buffer,
                        Capture::Dcs(buffer) => buffer,
                        Capture::Osc(buffer) => buffer,
                    };
                    if self.capture_esc {
                        self.capture_esc = false;
                        if byte == b'\\' {
                            complete = true;
                        } else {
                            buffer.push(0x1b);
                            buffer.push(byte);
                        }
                    } else if byte == 0x1b {
                        self.capture_esc = true;
                    } else if is_osc && byte == 0x07 {
                        complete = true;
                    } else {
                        buffer.push(byte);
                    }
                    if buffer.len() > MAX_SEQUENCE_BYTES {
                        self.capture_overflow = true;
                        buffer.clear();
                    }
                }
                if complete {
                    let capture = self.capture.take().expect("capture");
                    let overflow = std::mem::take(&mut self.capture_overflow);
                    match capture {
                        Capture::Apc(payload) if !overflow => handle_kitty(
                            &payload,
                            &share.meta,
                            &share.kitty,
                            share.graphics,
                            &mut self.pending,
                        ),
                        Capture::Dcs(payload) if !overflow => handle_dcs(
                            &payload,
                            &share.screen,
                            &share.images,
                            share.graphics,
                            share.scrollback,
                        ),
                        Capture::Osc(payload) if !overflow => handle_osc(&payload, share),
                        _ => {}
                    }
                }
                continue;
            }
            if self.esc {
                self.esc = false;
                match byte {
                    b'_' => {
                        flush_normal(share, &mut self.normal, true, !self.split_csi);
                        self.split_csi = false;
                        self.capture = Some(Capture::Apc(Vec::new()));
                    }
                    b'P' => {
                        flush_normal(share, &mut self.normal, true, !self.split_csi);
                        self.split_csi = false;
                        self.capture = Some(Capture::Dcs(Vec::new()));
                    }
                    b']' => {
                        flush_normal(share, &mut self.normal, true, !self.split_csi);
                        self.split_csi = false;
                        self.capture = Some(Capture::Osc(Vec::new()));
                    }
                    b'[' => {
                        self.csi_start = Some(self.normal.len());
                        self.csi.begin();
                        self.normal.push(0x1b);
                        self.normal.push(byte);
                    }
                    _ => {
                        self.normal.push(0x1b);
                        self.normal.push(byte);
                    }
                }
                continue;
            }
            if self.csi.is_active() {
                if byte == 0x1b {
                    self.csi.abort();
                    self.csi_start = None;
                    self.esc = true;
                } else {
                    self.normal.push(byte);
                    if let Some(sequence) = self.csi.feed(byte) {
                        let start = self.csi_start.take().unwrap_or(0);
                        let is_sgr = sequence.final_byte == b'm';
                        let is_alt_screen = sequence.private_mode_change().is_some_and(|change| {
                            change
                                .modes
                                .iter()
                                .any(|mode| matches!(mode, 47 | 1047 | 1049))
                        });
                        if is_alt_screen {
                            let sequence_bytes =
                                self.normal.split_off(start.min(self.normal.len()));
                            flush_normal(share, &mut self.normal, true, !self.split_csi);
                            self.split_csi = false;
                            self.normal = sequence_bytes;
                            flush_normal(share, &mut self.normal, false, false);
                        } else if is_sgr {
                            flush_normal(share, &mut self.normal, true, !self.split_csi);
                            self.split_csi = false;
                        }
                        observe_csi(&mut self.keyboard, &sequence, &share.meta, &share.style);
                        if is_sgr {
                            lock(&share.style).apply_sgr(&sequence.body);
                        }
                    }
                }
                continue;
            }
            if byte == 0x1b {
                self.esc = true;
            } else {
                self.normal.push(byte);
            }
        }
        if self.capture.is_none() {
            flush_normal(share, &mut self.normal, true, !self.split_csi);
            self.split_csi = false;
            if self.csi.is_active() {
                self.csi_start = Some(0);
                self.split_csi = true;
            }
        }
    }
}

fn flush_normal(share: &SurfaceState, normal: &mut Vec<u8>, record_styles: bool, mark_text: bool) {
    if normal.is_empty() {
        return;
    }
    let needs_record = record_styles && {
        let style = lock(&share.style);
        !style.current().is_default() || !style.is_empty()
    };
    // A recording flush diffs the grid around this write. It reuses the frame
    // the previous recording flush left behind, so it snapshots the grid once
    // instead of twice; the styles themselves are carried by `record`.
    let before = needs_record.then(|| {
        // Screen before style, matching `screen_view`, so a repaint that holds
        // one cannot deadlock the reader holding the other in the opposite
        // order.
        let engine = lock(&share.screen);
        let (rows, cols) = engine.size();
        let text_start = TextStart {
            cursor: engine.cursor(),
            rows,
            cols,
            scrollback: engine.scrollback_len(),
        };
        let mut style = lock(&share.style);
        (style.begin(engine.as_ref()), text_start)
    });
    if let Some(output) = &share.output {
        // Only the bytes the engine is about to consume, so the log is the
        // program's text and not a re-render of the grid.
        let mut tap = lock(output);
        tap.extend_from_slice(normal);
        // Bound the buffer: a shell that never drains it must not grow without
        // limit. A drain happens every frame, so this is generous.
        if tap.len() > MAX_OUTPUT_TAP {
            let cut = tap.len() - MAX_OUTPUT_TAP;
            tap.drain(..cut);
        }
    }
    lock(&share.screen).process(normal);
    if needs_record {
        let after = {
            let engine = lock(&share.screen);
            GridSnapshot::from_engine(engine.as_ref())
        };
        let mut style = lock(&share.style);
        let (before, text_start) = before.expect("a recording flush took a before-frame");
        style.record(&before, after, share.scrollback);
        if mark_text {
            style.record_text(
                text_start.cursor,
                text_start.rows,
                text_start.cols,
                text_start.scrollback,
                normal,
            );
        }
    } else {
        // This flush changed the grid without recording a style, so the carried
        // frame no longer matches it. Drop it rather than diff the next
        // recording flush across a write it never saw.
        lock(&share.style).clear_frame();
    }
    normal.clear();
}

struct TextStart {
    cursor: (u16, u16),
    rows: u16,
    cols: u16,
    scrollback: usize,
}

/// Hand an OSC to `vt100` and update the hyperlink state. The text before it
/// was already flushed, so the link starts at the right cell.
fn handle_osc(payload: &[u8], share: &SurfaceState) {
    let mut sequence = Vec::with_capacity(payload.len() + 3);
    sequence.extend_from_slice(b"\x1b]");
    sequence.extend_from_slice(payload);
    sequence.push(0x07);
    flush_normal(share, &mut sequence, false, false);
    lock(&share.style).apply_osc(payload);
    observe_osc(payload, &share.meta);
    record_prompt_mark(payload, share);
    // The builtin engine stores OSC 1337 in its own callback. Other engines
    // ignore it, so the side channel does the work for them.
    if share.backend != Backend::Builtin
        && share.graphics
        && let Some(body) = payload.strip_prefix(b"1337;")
    {
        let (row, col, scrollback_len) = {
            let engine = lock(&share.screen);
            let (row, col) = engine.cursor();
            (row, col, engine.scrollback_len())
        };
        store_iterm_image(
            row,
            col,
            scrollback_len,
            body,
            &share.images,
            share.scrollback,
        );
    }
}

/// Record an OSC 133/633 prompt mark against the line the cursor is on. The
/// grid is already up to date: `handle_osc` flushed the text before it.
fn record_prompt_mark(payload: &[u8], share: &SurfaceState) {
    let Some(event) = prompt::parse(payload) else {
        return;
    };
    let (line, scrollback_len, alternate) = {
        let engine = lock(&share.screen);
        let (row, _) = engine.cursor();
        (
            engine.scrollback_len() + usize::from(row),
            engine.scrollback_len(),
            engine.alternate_screen(),
        )
    };
    if alternate {
        return;
    }
    let mut marks = lock(&share.prompts);
    marks.record(line, event, std::time::Instant::now());
    // Pruning keeps `capacity` lines of history behind the live screen, so a
    // mark survives scrolling; the view offset is not the bound.
    marks.prune(scrollback_len, share.scrollback);
}

/// Side-channel OSC parsing shared by every engine: cwd, progress,
/// notifications and OSC 52. The builtin parser also sees these, but setting
/// the same value twice is harmless and keeps the Alacritty backend at parity.
fn observe_osc(payload: &[u8], meta: &Arc<Mutex<ScreenMeta>>) {
    let params: Vec<&[u8]> = payload.split(|byte| *byte == b';').collect();
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    let first = params.first().copied().unwrap_or_default();
    let mut meta = lock(meta);
    if first == b"7".as_slice() {
        if let Some(url) = params.get(1) {
            meta.cwd = parse_file_url(&text(url));
        }
    } else if first == b"9".as_slice() {
        if params.get(1).is_some_and(|param| *param == b"4".as_slice()) {
            if params.get(2).is_some_and(|param| *param == b"0".as_slice()) {
                meta.progress = Some(None);
            } else if params.get(2).is_some() {
                let value = params
                    .get(3)
                    .map(|param| text(param))
                    .unwrap_or_default()
                    .parse::<f32>()
                    .ok();
                meta.progress = Some(value.map(|value| (value / 100.0).clamp(0.0, 1.0)));
            }
        } else if let Some(body) = params.get(1) {
            meta.notification = Some(text(body));
        }
    } else if first == b"777".as_slice() {
        if let Some(body) = params.get(2) {
            meta.notification = Some(text(body));
        }
    } else if first == b"7501".as_slice() {
        // Everything after `7501;` is the body, colons included, so rejoin
        // the split rather than reading a single param.
        if let Some(body) = payload.get(b"7501;".len()..)
            && let Some(report) = parse_agent_status(&String::from_utf8_lossy(body))
        {
            meta.agent_status = Some(report);
        }
    } else if first == b"7577".as_slice() {
        // Program resume is authenticated: the shell verifies the mac against
        // its per-terminal token before trusting this. Keep the raw body.
        if let Some(body) = payload.get(b"7577;".len()..) {
            meta.agent_resume = Some(String::from_utf8_lossy(body).into_owned());
        }
    } else if first == b"52".as_slice()
        && let Some(data) = params.get(2)
    {
        if data == &b"?".as_slice() {
            let selection = params.get(1).map(|param| text(param)).unwrap_or_default();
            meta.clipboard_read = Some(selection);
        } else if let Some(bytes) = decode_base64_bytes(data) {
            meta.clipboard = Some(String::from_utf8_lossy(&bytes).into_owned());
        }
    }
}

/// DECSET 2026 and the kitty keyboard protocol are both carried in CSI
/// sequences `vt100` drops. Record them for the renderer and the key encoder.
fn observe_csi(
    keyboard: &mut KittyKeyboard,
    sequence: &Csi,
    meta: &Arc<Mutex<ScreenMeta>>,
    style: &Arc<Mutex<StyleState>>,
) {
    const SYNCHRONIZED_OUTPUT: u16 = 2026;
    const ALTERNATE_SCREENS: [u16; 3] = [47, 1047, 1049];

    let change = sequence.private_mode_change();
    let prefix = sequence.body.first().copied();
    let is_kitty_control =
        sequence.final_byte == b'u' && matches!(prefix, Some(b'?' | b'>' | b'=' | b'<'));
    let is_mutation = is_kitty_control && prefix != Some(b'?');
    let decscusr =
        (sequence.final_byte == b'q' && sequence.body.last() == Some(&b' ')).then(|| {
            let value =
                std::str::from_utf8(&sequence.body[..sequence.body.len().saturating_sub(1)])
                    .ok()
                    .and_then(|text| text.parse().ok())
                    .unwrap_or(0);
            CursorStyle::from_decscusr(value)
        });
    if change.is_none() && !is_kitty_control && decscusr.is_none() {
        return;
    }

    if let Some(change) = &change
        && change
            .modes
            .iter()
            .any(|mode| ALTERNATE_SCREENS.contains(mode))
    {
        keyboard.set_alternate_screen(change.is_enabled);
        lock(style).set_alternate_screen(change.is_enabled);
    }
    let synchronized_output = change.as_ref().and_then(|change| {
        change
            .modes
            .contains(&SYNCHRONIZED_OUTPUT)
            .then_some(change.is_enabled)
    });
    let focus_reporting = change
        .as_ref()
        .and_then(|change| change.modes.contains(&1004).then_some(change.is_enabled));
    let reply = if is_kitty_control {
        keyboard.observe(sequence)
    } else {
        None
    };
    if change.is_none() && reply.is_none() && !is_mutation && decscusr.is_none() {
        return;
    }

    let mut meta = lock(meta);
    if let Some(style) = decscusr {
        meta.cursor_style = style;
    }
    if let Some(is_enabled) = focus_reporting {
        meta.is_focus_reporting_enabled = is_enabled;
    }
    if let Some(is_enabled) = synchronized_output {
        meta.is_synchronized_output_enabled = is_enabled;
    }
    if let Some(reply) = reply {
        meta.responses.push(reply);
    }
    meta.kitty_keyboard_flags = keyboard.current();
}

/// A DCS is sixel when the part before `q` is only its numeric parameters.
fn sixel_payload(payload: &[u8]) -> Option<&[u8]> {
    let position = payload.iter().position(|byte| *byte == b'q')?;
    let params = &payload[..position];
    if params
        .iter()
        .all(|byte| byte.is_ascii_digit() || *byte == b';')
    {
        Some(&payload[position + 1..])
    } else {
        None
    }
}

fn handle_dcs(
    payload: &[u8],
    screen: &Arc<Mutex<Parser>>,
    images: &Arc<Mutex<Vec<ImageView>>>,
    graphics: bool,
    scrollback: usize,
) {
    let Some(data) = sixel_payload(payload) else {
        // Not sixel: hand the sequence back to vt100, which ignored it before.
        let mut sequence = Vec::with_capacity(payload.len() + 4);
        sequence.extend_from_slice(b"\x1bP");
        sequence.extend_from_slice(payload);
        sequence.extend_from_slice(b"\x1b\\");
        lock(screen).process(&sequence);
        return;
    };
    if !graphics {
        return;
    }
    let Some(image) = sixel::decode(data) else {
        return;
    };
    let (row, col, scrollback_len) = {
        let engine = lock(screen);
        let (row, col) = engine.cursor();
        (row, col, engine.scrollback_len())
    };
    push_image(
        images,
        scrollback,
        scrollback_len + usize::from(row),
        usize::from(col),
        image.width,
        image.height,
        Dimension::Auto,
        Dimension::Auto,
        image.pixels,
    );
}

fn handle_kitty(
    payload: &[u8],
    meta: &Arc<Mutex<ScreenMeta>>,
    kitty: &Arc<Mutex<HashMap<u32, KittyImage>>>,
    graphics: bool,
    pending: &mut KittyPending,
) {
    let Some(rest) = payload.strip_prefix(b"G") else {
        return;
    };
    let text = String::from_utf8_lossy(rest);
    let (control, data) = text.split_once(';').unwrap_or((&text, ""));
    let mut more = false;
    for pair in control.split(',').filter(|pair| !pair.is_empty()) {
        if let Some(value) = pair.strip_prefix("m=") {
            more = value != "0";
        }
    }
    if more {
        if pending.control.is_none() {
            pending.control = Some(control.to_string());
        }
        pending.data.extend_from_slice(data.as_bytes());
        return;
    }
    let control = pending
        .control
        .take()
        .unwrap_or_else(|| control.to_string());
    let mut bytes = data.as_bytes().to_vec();
    if !pending.data.is_empty() {
        bytes.splice(0..0, std::mem::take(&mut pending.data));
    }
    let mut map = std::collections::HashMap::new();
    for pair in control.split(',').filter(|pair| !pair.is_empty()) {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        map.insert(key, value);
    }
    let action = map.get("a").copied().unwrap_or("t");
    let id: u32 = map
        .get("i")
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);
    if action == "q" {
        // Capability probe. Shared memory is never supported, and graphics may
        // be switched off; either way the program falls back to text.
        let is_supported = graphics && id != 0 && map.get("t").copied() != Some("s");
        let status = if is_supported { "OK" } else { "ENOTSUPPORTED" };
        lock(meta)
            .responses
            .push(format!("\x1b_Gi={id};{status}\x1b\\"));
        return;
    }
    let mut store = lock(kitty);
    if action == "d" {
        match map.get("d").copied() {
            Some("A") => store.clear(),
            _ => {
                if id != 0 {
                    store.remove(&id);
                }
            }
        }
        return;
    }
    if !graphics || id == 0 {
        return;
    }
    if action == "p" {
        return;
    }
    let Some(raw) = decode_base64_bytes(&bytes) else {
        return;
    };
    let format = map.get("f").copied().unwrap_or("32");
    let (width, height, pixels) = match format {
        "100" => match decode_png(&raw) {
            Some(value) => value,
            None => return,
        },
        "24" | "32" => {
            let width: u32 = map.get("s").and_then(|v| v.parse().ok()).unwrap_or(0);
            let height: u32 = map.get("v").and_then(|v| v.parse().ok()).unwrap_or(0);
            if width == 0 || height == 0 || width > MAX_IMAGE_AXIS || height > MAX_IMAGE_AXIS {
                return;
            }
            if format == "24" {
                if raw.len() != width as usize * height as usize * 3 {
                    return;
                }
                let pixels = raw
                    .chunks(3)
                    .flat_map(|pixel| [pixel[0], pixel[1], pixel[2], 255])
                    .collect();
                (width, height, pixels)
            } else {
                if raw.len() != width as usize * height as usize * 4 {
                    return;
                }
                (width, height, raw)
            }
        }
        _ => return,
    };
    store.insert(
        id,
        KittyImage {
            id,
            width,
            height,
            pixels: Arc::new(pixels),
        },
    );
    while store.len() > MAX_IMAGES {
        if let Some(oldest) = store.keys().next().copied() {
            store.remove(&oldest);
        }
    }
}

mod control;
pub mod grid;
mod grid_history;
mod program_status;
use alacritty_terminal::{
    Term,
    event::{Event, EventListener, WindowSize},
    grid::Dimensions,
    index::{Column, Line},
    term::{
        ClipboardType, Config, TermMode as Mode,
        cell::{Cell, Flags},
    },
    vte::ansi::{Color, NamedColor, Processor, Rgb},
};
use std::sync::mpsc::{self, Receiver, Sender};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Size(pub u16, pub u16);
impl Dimensions for Size {
    fn columns(&self) -> usize {
        self.0 as usize
    }
    fn screen_lines(&self) -> usize {
        self.1 as usize
    }
    fn total_lines(&self) -> usize {
        self.screen_lines()
    }
}
struct Events(Sender<Event>);
impl EventListener for Events {
    fn send_event(&self, event: Event) {
        if matches!(
            event,
            Event::PtyWrite(_)
                | Event::ColorRequest(..)
                | Event::TextAreaSizeRequest(_)
                | Event::ClipboardStore(ClipboardType::Clipboard, _)
        ) {
            let _ = self.0.send(event);
        }
    }
}

pub struct Screen {
    history: grid_history::History,
    status: program_status::ProgramStatus,
    term: Term<Events>,
    parser: Processor,
    events: Receiver<Event>,
    pending: Vec<u8>,
    clipboard_enabled: bool,
    clipboard_request: Option<String>,
    size: Size,
    directory: Option<String>,
    mouse: u16,
    pointing_hand: bool,
    synchronized: Option<std::time::Instant>,
}
impl Screen {
    pub fn size(&self) -> Size {
        self.size
    }
    pub fn directory(&self) -> Option<&str> {
        self.directory.as_deref()
    }
    pub fn set_directory(&mut self, path: &str) {
        self.directory = Some(path.to_owned())
    }
    /// Current execution hints on the owner. Viewer checkpoints contain
    /// display state only. The owner remains authoritative across reattaches.
    pub fn activity(&self) -> Option<(bool, bool)> {
        self.status.flags()
    }
    pub fn visible_lines(&self) -> Vec<String> {
        self.lines(self.size.1 as usize)
    }

    pub fn new(size: Size) -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            history: Default::default(),
            status: Default::default(),
            term: Term::new(
                Config {
                    scrolling_history: grid_history::RETAINED,
                    kitty_keyboard: true,
                    ..Config::default()
                },
                &size,
                Events(tx),
            ),
            parser: Processor::new(),
            events: rx,
            pending: vec![],
            clipboard_enabled: false,
            clipboard_request: None,
            size,
            directory: None,
            mouse: 0,
            pointing_hand: false,
            synchronized: None,
        }
    }
    /// Alacritty allocates scrollback in chunks. Drop only the unused rows.
    pub fn trim_cache(&mut self) {
        self.term.grid_mut().truncate();
    }
    /// Opt in only on a live viewer. Never arm partway through a control
    /// sequence restored from a checkpoint or started while inactive.
    pub fn set_clipboard_requests(&mut self, enabled: bool) {
        self.clipboard_enabled = enabled && (self.clipboard_enabled || self.pending.is_empty());
        if !enabled {
            self.clipboard_request = None;
        }
    }

    /// The latest OSC 52 clipboard write since the last take. This is a
    /// request for the viewer to authorize, never part of a checkpoint.
    pub fn take_clipboard_request(&mut self) -> Option<String> {
        self.clipboard_request.take()
    }

    pub fn bracketed_paste(&self) -> bool {
        self.term.mode().contains(Mode::BRACKETED_PASTE)
    }

    pub fn key(&self, name: &str) -> anyhow::Result<Vec<u8>> {
        let arrow = match name {
            "enter" => return Ok(vec![b'\r']),
            "escape" => return Ok(vec![0x1b]),
            "tab" => return Ok(vec![b'\t']),
            "up" => b'A',
            "down" => b'B',
            "right" => b'C',
            "left" => b'D',
            _ => anyhow::bail!("Expected enter, escape, tab, up, down, left or right"),
        };
        let mode = if self.term.mode().contains(Mode::APP_CURSOR) {
            b'O'
        } else {
            b'['
        };
        Ok(vec![0x1b, mode, arrow])
    }

    pub fn resize(&mut self, size: Size) {
        self.size = size;
        self.term.resize(size);
        if self.history.epoch != 0 {
            self.restart_history();
        }
    }
    fn process(&mut self, data: &[u8], changed: &mut bool, answers: &mut Vec<u8>) {
        let mut query = false;
        if let Some(csi) = data.strip_prefix(b"\x1b[") {
            let (&end, args) = csi.split_last().unwrap();
            query = matches!(end, b'n' | b'c')
                || (end == b't'
                    && matches!(
                        args,
                        b"11" | b"13" | b"14" | b"15" | b"16" | b"18" | b"19" | b"20" | b"21"
                    ))
                || csi == b"?u"
                || csi.ends_with(b"$p")
                || csi == b">q"
                || csi.ends_with(b"*y");
            if let Some(params) = args
                .strip_prefix(b"?")
                .filter(|_| matches!(end, b'h' | b'l'))
            {
                for key in params.split(|c| *c == b';') {
                    match key {
                        b"1049" | b"1047" | b"47" | b"1000" | b"1002" | b"1003" if end == b'l' => {
                            self.pointing_hand = false
                        }
                        b"1005" | b"1006" | b"1015" | b"1016" => {
                            self.mouse = if end == b'h' {
                                std::str::from_utf8(key).unwrap().parse().unwrap()
                            } else {
                                0
                            }
                        }
                        _ => (),
                    }
                }
            }
        } else if let Some(osc) = data.strip_prefix(b"\x1b]") {
            if osc.starts_with(b"7501;") {
                self.status.receive(data, answers);
                return;
            }
            let osc = String::from_utf8_lossy(osc);
            let part = osc.trim_end_matches(['\x07', '\x1b', '\\']);
            if let Some(shape) = part.strip_prefix("22;") {
                if !shape.starts_with('?') {
                    let hand = shape == "pointer";
                    *changed |= hand != self.pointing_hand;
                    self.pointing_hand = hand;
                }
                return;
            }
            if part.split(';').take(2).eq(["133", "A"]) {
                self.pointing_hand = false;
                self.status.prompt();
            }
            query = part.ends_with(";?")
                || part.starts_with("1337;Report")
                || part.starts_with("1337;Capabilities");
            if let Some(url) = part
                .strip_prefix("7;file://")
                .and_then(|s| s.find('/').map(|i| &s[i..]))
            {
                self.directory = Some(
                    percent_encoding::percent_decode_str(url)
                        .decode_utf8_lossy()
                        .chars()
                        .take(2048)
                        .collect(),
                )
            }
        } else if data == b"\x1bc" {
            self.status = Default::default();
            self.mouse = 0;
            self.pointing_hand = false;
            self.synchronized = None;
        } else if data.starts_with(b"\x1bP$q") || data.starts_with(b"\x1bP+q") || data == b"\x1bZ" {
            query = true
        }
        // Synchronized updates affect rendering only. Don't delay the authoritative grid.
        match data {
            b"\x1b[?2026h" => {
                self.synchronized
                    .get_or_insert_with(std::time::Instant::now);
            }
            b"\x1b[?2026l" => self.synchronized = None,
            _ => self.advance(data),
        }
        for event in self.events.try_iter() {
            let answer = match event {
                Event::ClipboardStore(_, text) => {
                    if self.clipboard_enabled && !text.is_empty() && text.len() <= 65536 {
                        self.clipboard_request = Some(text);
                    }
                    continue;
                }
                Event::PtyWrite(s) => s,
                Event::TextAreaSizeRequest(f) => f(WindowSize {
                    num_cols: self.size.0,
                    num_lines: self.size.1,
                    cell_width: 8,
                    cell_height: 16,
                }),
                Event::ColorRequest(index, f) => f(if index == NamedColor::Background as usize {
                    Rgb {
                        r: 14,
                        g: 16,
                        b: 20,
                    }
                } else {
                    Rgb {
                        r: 220,
                        g: 225,
                        b: 230,
                    }
                }),
                _ => continue,
            };
            query = true;
            answers.extend(answer.as_bytes());
        }
        if !query {
            *changed = true
        }
    }
    pub fn lines(&self, count: usize) -> Vec<String> {
        let grid = self.term.grid();
        let end = grid.screen_lines() as i32;
        let start = (end - count.min(grid.total_lines()) as i32).max(-(grid.history_size() as i32));
        (start..end)
            .map(|i| {
                let mut s = String::new();
                for c in 0..grid.columns() {
                    let cell = &grid[Line(i)][Column(c)];
                    if !cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                        s.push(cell.c);
                        if let Some(extra) = cell.zerowidth() {
                            s.extend(extra)
                        }
                    }
                }
                s.truncate(s.trim_end().len());
                s
            })
            .collect()
    }
}

impl Screen {
    pub fn checkpoint(&self) -> anyhow::Result<Vec<u8>> {
        use bincode::Options;
        let state = (
            crate::CHECKPOINT_VERSION,
            self.size.0,
            self.size.1,
            self.term.snapshot(),
            self.parser.snapshot(),
            &self.pending,
            &self.directory,
            self.mouse,
            self.pointing_hand,
            self.history.epoch,
            self.history.first,
            self.synchronized
                .map(|t| t.elapsed().as_millis().min(150) as u64),
        );
        Ok(bincode::DefaultOptions::new()
            .with_limit(crate::MAX_RECORD as u64)
            .serialize(&state)?)
    }
    #[allow(clippy::type_complexity)] // Mirrors the ordered checkpoint fields above.
    pub fn restore(bytes: &[u8]) -> anyhow::Result<Self> {
        use bincode::Options;
        let (
            version,
            x,
            y,
            term,
            parser,
            pending,
            directory,
            mouse,
            pointing_hand,
            epoch,
            first,
            sync,
        ): (
            u8,
            u16,
            u16,
            _,
            _,
            Vec<u8>,
            Option<String>,
            u16,
            bool,
            u32,
            u64,
            Option<u64>,
        ) = bincode::DefaultOptions::new()
            .with_limit(crate::MAX_RECORD as u64)
            .deserialize(bytes)?;
        anyhow::ensure!(
            version == crate::CHECKPOINT_VERSION
                && first < u64::MAX - 4096
                && control::valid(&pending),
            "invalid checkpoint"
        );
        let mut s = Self::new(Size(x, y).valid()?);
        anyhow::ensure!(s.term.restore(term), "invalid terminal state");
        anyhow::ensure!(s.parser.restore(parser), "invalid parser state");
        s.pending = pending;
        s.directory = directory;
        s.mouse = mouse;
        s.pointing_hand = pointing_hand;
        s.history.epoch = epoch;
        s.history.first = first;
        s.synchronized = sync.and_then(|m| {
            std::time::Instant::now().checked_sub(std::time::Duration::from_millis(m.min(150)))
        });
        Ok(s)
    }

    pub fn scroll(&mut self, lines: i32) {
        self.term
            .scroll_display(alacritty_terminal::grid::Scroll::Delta(
                lines.clamp(-1500, 1500),
            ));
    }
    pub fn snapshot(&self) -> serde_json::Value {
        use serde_json::json;
        let mode = self.term.mode();
        let grid = self.term.grid();
        let offset = grid.display_offset() as i32;
        let point = grid.cursor.point;
        let color = |c: Color| -> i32 {
            let rgb = |v: Rgb| i32::from_be_bytes([0, v.r, v.g, v.b]);
            let i = match c {
                Color::Spec(v) => return rgb(v),
                Color::Indexed(i) => i as usize,
                Color::Named(n) => n as usize,
            };
            if i < 269
                && let Some(v) = self.term.colors()[i]
            {
                return rgb(v);
            }
            match i {
                0..16 => [
                    0x17191d, 0xe06c75, 0x98c379, 0xe5c07b, 0x61afef, 0xc678dd, 0x56b6c2, 0xd7dae0,
                    0x636d83, 0xff818b, 0xb4e88a, 0xffd68c, 0x7dc4ff, 0xe69dff, 0x70dada, 0xffffff,
                ][i],
                16..232 => {
                    let i = i - 16;
                    let f = |n: usize| if n == 0 { 0 } else { 55 + 40 * n as i32 };
                    (f(i / 36) << 16) | (f((i / 6) % 6) << 8) | f(i % 6)
                }
                232..256 => (8 + 10 * (i as i32 - 232)) * 0x10101,
                _ => -1,
            }
        };
        let lines: Vec<Vec<_>> = (0..self.size.1)
            .map(|row| {
                grid[Line(row as i32 - offset)][..]
                    .iter()
                    .filter(|c| !c.flags.contains(Flags::WIDE_CHAR_SPACER))
                    .map(|c| {
                        let mut text = c.c.to_string();
                        if let Some(extra) = c.zerowidth() {
                            text.extend(extra)
                        }
                        json!([
                            text,
                            color(c.fg),
                            color(c.bg),
                            grid::pen(c),
                            if c.flags.contains(Flags::WIDE_CHAR) {
                                2
                            } else {
                                1
                            }
                        ])
                    })
                    .collect()
            })
            .collect();
        json!({"cols":self.size.0,"rows":self.size.1,"x":point.column.0,"y":point.line.0,"cursor":offset==0&&mode.contains(Mode::SHOW_CURSOR),"mouse":mode.intersects(Mode::MOUSE_MODE)&&self.mouse==1006,"paste":self.bracketed_paste(),"app_cursor":mode.contains(Mode::APP_CURSOR),"kitty":mode.contains(Mode::DISAMBIGUATE_ESC_CODES),"mouse_drag":mode.contains(Mode::MOUSE_DRAG),"mouse_motion":mode.contains(Mode::MOUSE_MOTION),"lines":lines})
    }
}

use super::*;

pub const LIMIT: usize = 4_000_000;

#[derive(Default)]
pub struct View {
    stream: u32,
    revision: u32,
    deferred: bool,
    previous: Vec<Vec<Cell>>,
    state: Vec<u8>,
}
fn word(out: &mut Vec<u8>, n: usize) {
    out.extend((n as u16).to_be_bytes())
}
fn color(out: &mut Vec<u8>, color: Color) {
    match color {
        Color::Spec(rgb) => out.extend([2, rgb.r, rgb.g, rgb.b]),
        Color::Indexed(i) => out.extend([1, i]),
        Color::Named(i) if (i as u32) < 16 => out.extend([1, i as u8]),
        _ => out.push(0),
    }
}
pub(super) fn pen(c: &Cell) -> u8 {
    [
        Flags::BOLD,
        Flags::DIM,
        Flags::ITALIC,
        Flags::ALL_UNDERLINES,
        Flags::INVERSE,
        Flags::HIDDEN,
        Flags::STRIKEOUT,
        Flags::WRAPLINE,
    ]
    .into_iter()
    .enumerate()
    .fold(0, |bits, (i, f)| {
        bits | ((c.flags.intersects(f) as u8) << i)
    })
}
fn ascii(c: &Cell) -> bool {
    (' '..='~').contains(&c.c)
        && c.zerowidth().is_none()
        && !c
            .flags
            .intersects(Flags::WIDE_CHAR | Flags::WIDE_CHAR_SPACER)
}
fn same_style(a: &Cell, b: &Cell) -> bool {
    a.bg == b.bg && a.fg == b.fg && pen(a) == pen(b) && a.hyperlink() == b.hyperlink()
}
fn paint(out: &mut Vec<u8>, y: usize, old: &[Cell], row: &[Cell], style: &mut Cell) -> Option<()> {
    let mut x = 0;
    while x < row.len() {
        let c = &row[x];
        if old.get(x) == Some(c)
            || c.flags.contains(Flags::WIDE_CHAR_SPACER)
                && x > 0
                && row[x - 1].flags.contains(Flags::WIDE_CHAR)
        {
            x += 1;
            continue;
        }
        if !same_style(c, style) {
            out.extend([1, pen(c)]);
            color(out, c.fg);
            color(out, c.bg);
            let link = c.hyperlink();
            let url = link.as_ref().map_or("", |h| h.uri());
            word(out, u16::try_from(url.len()).ok()? as usize);
            out.extend(url.as_bytes());
            *style = c.clone();
        }
        let start = x;
        let run = ascii(c);
        out.push(if run { 2 } else { 4 });
        word(out, y);
        word(out, x);
        if run {
            while x < row.len()
                && old.get(x) != Some(&row[x])
                && ascii(&row[x])
                && same_style(&row[x], c)
            {
                x += 1
            }
            word(out, x - start);
            out.extend(row[start..x].iter().map(|g| g.c as u8));
        } else {
            let width = if c.flags.contains(Flags::WIDE_CHAR) && x + 1 < row.len() {
                2
            } else {
                1
            };
            let mut s = c.c.to_string();
            if let Some(extra) = c.zerowidth() {
                s.extend(extra)
            }
            out.push(width as u8);
            word(out, u16::try_from(s.len()).ok()? as usize);
            out.extend(s.as_bytes());
            x += width;
        }
        if out.len() > LIMIT {
            return None;
        }
    }
    Some(())
}

// A candidate only changes the reference rows. Exact comparisons repair every mismatch.
fn scroll(old: &[Vec<Cell>], rows: &[&[Cell]], first: usize) -> Option<(usize, usize, isize)> {
    let last = (first..rows.len()).rfind(|&y| rows[y] != old[y])?;
    if last - first < 3 {
        return None;
    }
    for d in 1..=(last - first).min(64) {
        for shift in [d as isize, -(d as isize)] {
            let from = if shift > 0 { first } else { first + d };
            let to = if shift > 0 { last - d } else { last };
            if to - from < 2 {
                continue;
            }
            let hit = |y: usize| rows[y] == old[y.wrapping_add_signed(shift)] && old[y] != rows[y];
            if [from, (from + to) / 2, to]
                .into_iter()
                .filter(|&y| hit(y))
                .count()
                >= 2
            {
                return Some((first, last, shift));
            }
        }
    }
    None
}

impl View {
    pub fn new(stream: u32) -> Self {
        Self {
            stream,
            ..Self::default()
        }
    }
    pub fn refresh(&self, s: &Screen) -> bool {
        (self.resized(s) || self.deferred) && !self.synchronizing(s)
    }
    fn synchronizing(&self, s: &Screen) -> bool {
        self.revision != 0
            && s.synchronized
                .is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(150))
    }
    fn resized(&self, s: &Screen) -> bool {
        self.previous.len() != s.size.screen_lines()
            || self
                .previous
                .first()
                .is_none_or(|r| r.len() != s.size.columns())
    }
    pub fn page(&self, screen: &Screen, epoch: u32, start: u64, count: usize) -> Option<Vec<u8>> {
        let end = screen.end_row();
        if epoch != screen.history.epoch
            || start < screen.history.first
            || !(1..=32).contains(&count)
            || start.checked_add(count as u64)? > end
        {
            return None;
        }
        let mut out = Vec::new();
        out.extend(self.stream.to_be_bytes());
        out.extend(epoch.to_be_bytes());
        out.extend(start.to_be_bytes());
        word(&mut out, screen.size.columns());
        word(&mut out, count);
        let mut style = Cell::default();
        let blank = vec![Cell::default(); screen.size.columns()];
        for y in 0..count {
            let line = Line(y as i32 - (end - start) as i32);
            paint(
                &mut out,
                y,
                &blank,
                &screen.term.grid()[line][..],
                &mut style,
            )?;
        }
        Some(out)
    }
    pub fn update(&mut self, s: &Screen) -> Result<Option<Vec<u8>>, &'static str> {
        if self.synchronizing(s) {
            self.deferred = true;
            return Ok(None);
        }
        self.deferred = false;
        let reset = self.resized(s);
        let grid = s.term.grid();
        let mode = s.term.mode();
        let mut state = Vec::new();
        word(&mut state, grid.columns());
        word(&mut state, grid.screen_lines());
        word(&mut state, grid.cursor.point.line.0 as usize);
        word(&mut state, grid.cursor.point.column.0);
        let modes = [
            Mode::SHOW_CURSOR,
            Mode::ALT_SCREEN,
            Mode::MOUSE_REPORT_CLICK,
            Mode::MOUSE_DRAG,
            Mode::MOUSE_MOTION,
            Mode::BRACKETED_PASTE,
            Mode::APP_CURSOR,
            Mode::APP_KEYPAD,
            Mode::FOCUS_IN_OUT,
            Mode::DISAMBIGUATE_ESC_CODES,
            Mode::REPORT_EVENT_TYPES,
            Mode::REPORT_ALTERNATE_KEYS,
            Mode::REPORT_ALL_KEYS_AS_ESC,
            Mode::REPORT_ASSOCIATED_TEXT,
        ];
        word(
            &mut state,
            modes
                .iter()
                .enumerate()
                .fold((s.pointing_hand as usize) << 14, |bits, (n, m)| {
                    bits | ((mode.contains(*m) as usize) << n)
                }),
        );
        word(&mut state, s.mouse as usize);
        state.extend(s.history.epoch.to_be_bytes());
        state.extend(s.history.first.to_be_bytes());
        state.extend(s.end_row().to_be_bytes());
        let rows: Vec<&[Cell]> = (0..grid.screen_lines())
            .map(|y| &grid[Line(y as i32)][..])
            .collect();
        let first = if reset {
            0
        } else {
            rows.iter()
                .zip(&self.previous)
                .position(|(a, b)| *a != b.as_slice())
                .unwrap_or(rows.len())
        };
        if first == rows.len() && state == self.state {
            return Ok(None);
        }
        let next = self.revision.checked_add(1).ok_or("grid frame overflow")?;
        let mut out = Vec::new();
        for v in [self.stream, if reset { 0 } else { self.revision }, next] {
            out.extend(v.to_be_bytes())
        }
        out.extend(&state);
        let mut style = Cell::default();
        let movement = if reset || first == rows.len() {
            None
        } else {
            scroll(&self.previous, &rows, first)
        };
        if let Some((a, b, d)) = movement {
            out.push(3);
            word(&mut out, a);
            word(&mut out, b);
            word(&mut out, d as usize);
        }
        if reset {
            self.previous = vec![vec![Cell::default(); grid.columns()]; rows.len()];
        } else if let Some((a, b, d)) = movement {
            let range = &mut self.previous[a..=b];
            let n = d.unsigned_abs();
            let count = range.len();
            let exposed = if d > 0 {
                range.rotate_left(n);
                &mut range[count - n..]
            } else {
                range.rotate_right(n);
                &mut range[..n]
            };
            for row in exposed {
                row.fill(Cell::default())
            }
        }
        for (y, row) in rows.into_iter().enumerate().skip(first) {
            let old = &mut self.previous[y];
            if row != old.as_slice() {
                if paint(&mut out, y, old, row, &mut style).is_none() {
                    // A partially applied delta cannot be the next frame's base.
                    self.previous.clear();
                    return Err("grid frame overflow");
                }
                old.clone_from_slice(row);
            }
        }
        self.revision = next;

        self.state = state;
        Ok(Some(out))
    }
}

impl Screen {
    pub fn pointer(&self, m: &serde_json::Value) -> anyhow::Result<String> {
        let x = m["x"].as_u64().unwrap_or(0);
        let y = m["y"].as_u64().unwrap_or(0);
        let phase = m["phase"].as_u64().unwrap_or(99);
        let mods = m["mods"].as_u64().unwrap_or(99);
        let value = m["value"].as_i64().unwrap_or(99);
        anyhow::ensure!(
            (1..=self.size.0 as u64).contains(&x)
                && (1..=self.size.1 as u64).contains(&y)
                && mods <= 7,
            "Invalid pointer"
        );
        let mode = self.term.mode();
        anyhow::ensure!(
            mode.intersects(Mode::MOUSE_MODE) && self.mouse == 1006,
            "SGR mouse disabled"
        );
        let encode =
            |code: i64, suffix| format!("\x1b[<{};{x};{y}{suffix}", code | (mods as i64) << 2);
        match (phase, value) {
            (0, 0) => Ok(encode(0, 'M') + &encode(0, 'm')),
            (0, -32..=32) => {
                Ok(encode(if value > 0 { 64 } else { 65 }, 'M')
                    .repeat(value.unsigned_abs() as usize))
            }
            (1, 0..=2) => Ok(encode(value, 'M')),
            (2, 0..=2) => Ok(encode(value, 'm')),
            (3, 0..=2) if mode.intersects(Mode::MOUSE_DRAG | Mode::MOUSE_MOTION) => {
                Ok(encode(32 + value, 'M'))
            }
            (4, 0) if mode.contains(Mode::MOUSE_MOTION) => Ok(encode(35, 'M')),
            _ => anyhow::bail!("Invalid or disabled pointer event"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn num(packet: &[u8], start: usize) -> u32 {
        u32::from_be_bytes(packet[start..start + 4].try_into().unwrap())
    }
    #[test]
    fn local_frames_do_not_depend_on_acknowledgements() {
        let mut s = Screen::new(Size(40, 6));
        let mut view = View::new(77);
        for i in 1..=12 {
            s.feed(format!("\rline {i:02}").as_bytes());
            let frame = view.update(&s).unwrap().unwrap();
            assert_eq!(num(&frame, 0), 77);
            assert_eq!((num(&frame, 4), num(&frame, 8)), (i - 1, i));
        }
        assert!(view.update(&s).unwrap().is_none());
    }
    #[test]
    fn scroll_and_resize_are_relative_to_the_receiver() {
        let mut s = Screen::new(Size(45, 8));
        s.enable_history();
        let mut v = View::new(4);
        for n in 1..=8 {
            s.feed(format!("\x1b[{n};1Hrow {n}").as_bytes());
        }
        let first = v.update(&s).unwrap().unwrap();
        assert_eq!(num(&first, 4), 0);
        s.feed(b"\x1b[2S");
        let up = v.update(&s).unwrap().unwrap();
        assert_eq!(&up[44..51], &[3, 0, 0, 0, 7, 0, 2]);
        s.feed(b"\x1b[1T");
        let down = v.update(&s).unwrap().unwrap();
        assert_eq!(&down[44..51], &[3, 0, 0, 0, 6, 255, 255]);
        let mut fresh = View::new(7);
        fresh.update(&s).unwrap();
        assert_eq!(fresh.previous, v.previous);
        s.resize(Size(599, 299));
        s.feed(b"\x1b[299;599HX");
        let full = v.update(&s).unwrap().unwrap();
        assert_eq!(num(&full, 4), 0);
        assert_eq!(&full[12..16], &[2, 87, 1, 43]);
        assert!(full.ends_with(b"X"));
    }
    #[test]
    fn cursor_only_and_last_row_deltas_match_a_fresh_snapshot() {
        let mut screen = Screen::new(Size(80, 24));
        screen.enable_history();
        let mut view = View::new(1);
        screen.feed(b"first row");
        view.update(&screen).unwrap();
        screen.feed(b"\x1b[24;1H");
        let cursor = view.update(&screen).unwrap().unwrap();
        assert_eq!(cursor.len(), 44);
        assert_eq!(&cursor[16..20], &[0, 23, 0, 0]);
        screen.feed(b"last row");
        let text = view.update(&screen).unwrap().unwrap();
        assert_eq!(&text[44..47], &[2, 0, 23]);
        let mut fresh = View::new(2);
        fresh.update(&screen).unwrap();
        assert_eq!(view.previous, fresh.previous);
        assert_eq!(view.state, fresh.state);
        assert!(view.update(&screen).unwrap().is_none());
    }
    #[test]
    fn pointer_modes_buttons_and_modifiers() {
        let mut s = Screen::new(Size(53, 36));
        let event = |phase, mods, value| {
            serde_json::json!({
                "x":2,"y":3,"phase":phase,"mods":mods,"value":value
            })
        };
        s.feed(b"\x1b[?1000h\x1b[?1006h");
        assert_eq!(s.pointer(&event(1, 6, 2)).unwrap(), "\x1b[<26;2;3M");
        assert_eq!(s.pointer(&event(2, 6, 2)).unwrap(), "\x1b[<26;2;3m");
        assert_eq!(s.pointer(&event(0, 2, 1)).unwrap(), "\x1b[<72;2;3M");
        assert!(s.pointer(&event(3, 0, 0)).is_err());
        s.feed(b"\x1b[?1002h");
        assert_eq!(s.pointer(&event(3, 1, 1)).unwrap(), "\x1b[<37;2;3M");
        assert!(s.pointer(&event(4, 0, 0)).is_err());
        s.feed(b"\x1b[?1003h");
        assert_eq!(s.pointer(&event(4, 4, 0)).unwrap(), "\x1b[<51;2;3M");
        for bad in [
            event(4, 0, 1),
            event(1, 8, 0),
            event(2, 0, 3),
            event(5, 0, 0),
            event(0, 0, 33),
        ] {
            assert!(s.pointer(&bad).is_err());
        }
    }

    #[test]
    fn synchronized_drawing_and_mouse_modes() {
        let mut s = Screen::new(Size(53, 36));
        s.enable_history();
        let mut v = View::new(1);
        v.update(&s).unwrap();
        let pointer = serde_json::json!({"x":2,"y":3,"phase":0,"mods":0,"value":-2});
        assert!(s.pointer(&pointer).is_err());
        s.feed(b"\x1b[?2026h\x1b[?25l\x1b[?1003h\x1b[?1006hA");
        assert!(v.update(&s).unwrap().is_none());
        assert!(!v.refresh(&s));
        assert_eq!(s.pointer(&pointer).unwrap(), "\x1b[<65;2;3M".repeat(2));
        s.feed(b"B\x1b[?25h\x1b[?2026l");
        assert!(v.refresh(&s));
        assert!(v.update(&s).unwrap().unwrap().ends_with(b"AB"));
        assert!(!v.refresh(&s));
        s.feed(b"\x1b[?2026hC");
        s.synchronized = Some(std::time::Instant::now() - std::time::Duration::from_secs(1));
        assert!(v.update(&s).unwrap().unwrap().ends_with(b"C"));
    }
}

use super::*;

pub(super) const RETAINED: usize = 1500;
// Allow a single parser step to grow history before trimming it. This counts
// evictions even when every retained line has identical text.
const EXTRA: usize = 300;

#[derive(Default)]
pub(super) struct History {
    pub epoch: u32,
    pub first: u64,
}

impl Screen {
    pub fn enable_history(&mut self) {
        if self.history.epoch == 0 {
            self.restart_history();
        }
    }

    pub(super) fn restart_history(&mut self) {
        self.history.epoch = self.history.epoch.wrapping_add(1).max(1);
        self.history.first = 0;
        if !self.term.mode().contains(Mode::ALT_SCREEN) {
            self.term.grid_mut().update_history(RETAINED);
            self.term.grid_mut().update_history(RETAINED + EXTRA);
        }
    }

    pub(super) fn advance(&mut self, data: &[u8]) {
        if self.history.epoch == 0 {
            self.parser.advance(&mut self.term, data);
            return;
        }
        // Screen::process passes a single escape sequence or plain PTY data.
        let chunk = if data.starts_with(b"\x1b") {
            data.len()
        } else {
            256
        };
        for part in data.chunks(chunk) {
            let alt = self.term.mode().contains(Mode::ALT_SCREEN);
            let before = self.term.grid().history_size();
            self.parser.advance(&mut self.term, part);
            let after = self.term.grid().history_size();
            if alt != self.term.mode().contains(Mode::ALT_SCREEN)
                || after < before
                || part == b"\x1bc"
            {
                self.restart_history();
            } else if after > RETAINED {
                self.history.first += (after - RETAINED) as u64;
                self.term.grid_mut().update_history(RETAINED);
                self.term.grid_mut().update_history(RETAINED + EXTRA);
            }
        }
    }
    pub(super) fn end_row(&self) -> u64 {
        self.history.first + self.term.grid().history_size() as u64
    }
}

#[cfg(test)]
mod tests {
    use super::super::grid::View;
    use super::*;
    #[test]
    fn history_survives_evictions_without_content_matching() {
        let mut s = Screen::new(Size(20, 4));
        s.enable_history();
        let view = View::new(1);
        s.feed(&b"same\r\n".repeat(1503));
        assert_eq!((s.history.first, s.end_row()), (0, 1500));
        let epoch = s.history.epoch;
        let old = view.page(&s, epoch, 900, 20).unwrap();
        s.feed(&b"same\r\n".repeat(600));
        assert_eq!((s.history.first, s.end_row()), (600, 2100));
        assert!(view.page(&s, epoch, 599, 1).is_none());
        assert_eq!(view.page(&s, epoch, 900, 20).unwrap(), old);
        assert!(view.page(&s, epoch, u64::MAX, 1).is_none());
        assert!(view.page(&s, epoch, 900, 33).is_none());
        assert!(view.page(&s, epoch, 2099, 2).is_none());
        assert!(view.page(&s, epoch, 2099, 0).is_none());
        s.resize(Size(24, 5));
        assert_ne!(s.history.epoch, epoch);
        assert!(view.page(&s, epoch, 900, 20).is_none());
    }
    #[test]
    fn history_tracks_output_when_screen_deltas_collapse() {
        let mut s = Screen::new(Size(20, 4));
        s.enable_history();
        let mut view = View::new(22);
        s.feed(b"\x1b[31mred\x1b[0m\r\n1\r\n2\r\n3\r\n4");
        let p = view.update(&s).unwrap().unwrap();
        assert_eq!(&p[24..28], &s.history.epoch.to_be_bytes());
        assert!(!p.windows(3).any(|w| w == b"red"));
        let epoch = s.history.epoch;
        let page = view.page(&s, epoch, 0, 1).unwrap();
        assert_eq!(&page[..4], &22_u32.to_be_bytes());
        assert_eq!(&page[4..8], &epoch.to_be_bytes());
        assert_eq!(&page[8..16], &0_u64.to_be_bytes());
        assert_eq!(&page[16..20], &[0, 20, 0, 1]);
        assert!(page.ends_with(b"red"));
        s.feed(b"\r\n5\r\n6");
        assert_eq!(view.page(&s, epoch, 0, 1).unwrap(), page);
        s.feed(b"\x1b[?1049h");
        assert!(view.page(&s, epoch, 0, 1).is_none());
        assert_eq!(s.end_row(), 0);
        s.feed(b"\x1b[?1049l");
        assert!(
            view.page(&s, s.history.epoch, 0, 1)
                .unwrap()
                .ends_with(b"red")
        );
        s.feed(b"\x1b[3J");
        assert_eq!(s.end_row(), 0);
        assert!(view.page(&s, epoch, 0, 1).is_none());
    }
}

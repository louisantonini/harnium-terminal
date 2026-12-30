//! Only hold escape sequences whose complete contents affect replies or
//! metadata. VTE owns UTF-8 continuation, including across checkpoints.
use super::Screen;

const ESC: u8 = 0x1b;
const MAX_CONTROL: usize = 1024 * 1024;

enum Step {
    More,
    Complete,
    Cancel,
    Restart,
}

fn step(prefix: &[u8], byte: u8) -> Step {
    use Step::*;
    if matches!(byte, 0x18 | 0x1a) {
        return Cancel;
    }
    let kind = prefix.get(1).copied();
    match kind {
        Some(b']') if byte == 7 => Complete,
        Some(b']' | b'P' | b'_' | b'^' | b'X') => {
            if byte == b'\\' && prefix.last() == Some(&ESC) {
                Complete
            } else {
                More
            }
        }
        _ if byte == ESC => Restart,
        None if matches!(byte, b'[' | b']' | b'P' | b'_' | b'^' | b'X' | 0x20..=0x2f) => More,
        Some(b'[') if !(0x40..=0x7e).contains(&byte) => More,
        Some(0x20..=0x2f) if byte < 0x30 => More,
        _ => Complete,
    }
}

pub(super) fn valid(pending: &[u8]) -> bool {
    pending.is_empty()
        || (pending.len() <= MAX_CONTROL
            && pending[0] == ESC
            && (1..pending.len()).all(|i| matches!(step(&pending[..i], pending[i]), Step::More)))
}

impl Screen {
    pub fn feed(&mut self, mut input: &[u8]) -> (bool, Vec<u8>) {
        let mut pending = std::mem::take(&mut self.pending);
        let mut changed = false;
        let mut answers = vec![];
        while !input.is_empty() {
            if pending.is_empty() {
                let n = input.iter().position(|&b| b == ESC).unwrap_or(input.len());
                if n != 0 {
                    self.process(&input[..n], &mut changed, &mut answers);
                    input = &input[n..];
                    continue;
                }
                pending.push(ESC);
                input = &input[1..];
                continue;
            }

            let byte = input[0];
            input = &input[1..];
            match step(&pending, byte) {
                Step::Restart => pending.truncate(1),
                Step::Cancel => pending.clear(),
                // A full prefix still waiting for its terminator cannot fit.
                // Only a trailing ESC matters for a split string terminator.
                Step::More if pending.len() == MAX_CONTROL => {
                    pending[MAX_CONTROL - 1] = if byte == ESC { ESC } else { 0 };
                }
                Step::More => pending.push(byte),
                Step::Complete => {
                    if pending.len() < MAX_CONTROL {
                        pending.push(byte);
                        self.process(&pending, &mut changed, &mut answers);
                    }
                    pending.clear();
                }
            }
        }
        if !pending.is_empty() || pending.capacity() <= 4096 {
            self.pending = pending;
        }
        (changed, answers)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Size;

    #[test]
    fn oversized_osc_discards_through_split_terminator_across_checkpoint() {
        let mut screen = Screen::new(Size(25, 3));
        screen.feed(b"ok\x1b]7;file:///ignore");
        for _ in 0..=MAX_CONTROL {
            screen.feed(b"x");
        }
        assert_eq!(screen.pending.len(), MAX_CONTROL);
        assert!(screen.feed(b"hidden\x1b").1.is_empty());
        let mut copy = Screen::restore(&screen.checkpoint().unwrap()).unwrap();
        for s in [&mut screen, &mut copy] {
            assert_eq!(s.feed(b"\\!\x1b[6n").1, b"\x1b[1;4R");
            assert_eq!(s.directory(), None);
            assert_eq!(s.visible_lines()[0], "ok!");
            assert!(s.pending.is_empty());
        }
    }

    #[test]
    fn invalid_pending_checkpoint_is_rejected() {
        let mut s = Screen::new(Size(25, 3));
        for pending in [
            b"\x1b[6n".to_vec(),
            b"x".to_vec(),
            vec![ESC; MAX_CONTROL + 1],
        ] {
            s.pending = pending;
            assert!(Screen::restore(&s.checkpoint().unwrap()).is_err());
        }
    }
}

use std::collections::VecDeque;
/// Offset between the producer and consumer clocks, including delivery delay.
#[derive(Default)]
pub struct Playback {
    samples: VecDeque<(u64, i128)>,
    offset: i128,
}
impl Playback {
    pub fn observe(&mut self, sent: u64, arrived: u64) {
        let elapsed = self
            .samples
            .back()
            .map_or(0, |(a, _)| arrived.saturating_sub(*a));
        while self.samples.len() >= 256
            || self
                .samples
                .front()
                .is_some_and(|(a, _)| arrived.saturating_sub(*a) > 1_500_000)
        {
            self.samples.pop_front();
        }
        self.samples
            .push_back((arrived, i128::from(arrived) - i128::from(sent)));
        let mut offsets = [0i128; 256];
        for (i, s) in self.samples.iter().enumerate() {
            offsets[i] = s.1
        }
        let len = self.samples.len();
        let target = *offsets[..len].select_nth_unstable((99 * len - 1) / 100).1;
        self.offset = if len == 1 {
            target
        } else {
            target.max(self.offset - i128::from(elapsed) * 3 / 100)
        };
    }
    pub fn ready(&self, sent: u64, now: u64) -> bool {
        i128::from(sent) + self.offset <= i128::from(now)
    }
}
#[test]
fn independent_clocks_and_recovery() {
    let mut p = Playback::default();
    for i in 0..600 {
        let sent = i * 16_667 + 900_000_000;
        let delay = if (60..180).contains(&i) {
            120000
        } else {
            60000
        };
        p.observe(sent, i * 16_667 + delay);
        if i == 60 || i == 190 {
            assert!(!p.ready(sent, i * 16_667 + 70_000))
        }
        if i == 599 {
            assert!(p.ready(sent, i * 16_667 + 60_000))
        }
    }
    p.observe(912_000_000, 12_025_000);
    assert!(p.ready(912_000_000, 12_025_000));
}

#[test]
fn ordered_jitter_has_fewer_visible_stalls_with_playback() {
    // A 60 Hz producer and a 120 Hz display. Later bytes cannot pass earlier bytes.
    let mut arrivals = Vec::new();
    let mut last = 0;
    for i in 0..600u64 {
        let delay = 20_000 + ((i * 7919 + 59 * i * i) % 100_001);
        last = last.max(i * 16_667 + delay);
        arrivals.push(last);
    }
    let gaps = |buffered: bool| {
        let mut clock = Playback::default();
        let (mut arrived, mut played, mut prev, mut stalls) = (0, 0, 0, 0);
        for now in (0..11_000_000u64).step_by(8333) {
            while arrived < 600 && arrivals[arrived] <= now {
                clock.observe(arrived as u64 * 16_667, arrivals[arrived]);
                arrived += 1;
            }
            let old = played;
            while played < arrived && (!buffered || clock.ready(played as u64 * 16_667, now)) {
                played += 1;
            }
            if old != played {
                if old > 90 && now - prev > 50_000 {
                    stalls += 1;
                }
                prev = now;
            }
        }
        assert_eq!(played, 600);
        stalls
    };
    let direct = gaps(false);
    let adaptive = gaps(true);
    eprintln!("gaps over 50ms after warmup: direct {direct}, adaptive {adaptive}");
    assert!(direct > 5 && adaptive < direct / 3);
}

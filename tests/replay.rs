use harnium_terminal::{Screen, Size, screen::grid::View};
#[test]
fn every_byte_split() {
    let bytes="abc\x1b7\x1b[?1049h\x1b[?1006h\x1b[>1u🌍\x1b[3b\x1b]8;;https://example.org\x1b\\x\x1b]8;;\x1b\\\x1b[6n\x1b[?1049l\x1b8!\x1b[6n".as_bytes();
    for i in 0..=bytes.len() {
        let mut original = Screen::new(Size(22, 5));
        original.enable_history();
        original.feed(&bytes[..i]);
        let mut copy = Screen::restore(&original.checkpoint().unwrap()).unwrap();
        assert_eq!(
            copy.feed(&bytes[i..]),
            original.feed(&bytes[i..]),
            "split {i}"
        );
        for data in [b"\x1b[?1049h\x1b[6n".as_slice(), b"\x1b[?1049l\x1b[3b"] {
            assert_eq!(original.feed(data), copy.feed(data));
            let frame = |s: &Screen| View::new(1).update(s).unwrap().unwrap();
            assert_eq!(frame(&original), frame(&copy), "split {i}");
        }
    }
}

#[test]
fn restored_history_survives_reflow_and_alternate_screen() {
    let mut screen = Screen::new(Size(80, 24));
    screen.enable_history();
    for i in 0..1800 {
        screen.feed(format!("line {i} {}\r\n", "界".repeat(12)).as_bytes());
    }
    for size in [Size(33, 8), Size(123, 44), Size(78, 31)] {
        screen.resize(size);
        screen.feed(b"\x1b[?1049h\x1b[4;6H\x1b[38:2::1:2:3mtest");
        let mut restored = Screen::restore(&screen.checkpoint().unwrap()).unwrap();
        let data = b"\x1b[6n\x1b[?1049l\x1b[6n";
        assert_eq!(screen.feed(data), restored.feed(data));
        assert_eq!(screen.visible_lines(), restored.visible_lines());
        assert_eq!(screen.checkpoint().unwrap(), restored.checkpoint().unwrap());
    }
}

#[test]
fn fragmented_input_matches_contiguous_replies_metadata_and_rendering() {
    let source = "π世🌍\x1b]7;file:///a%20b\x1b\\\x1b[6n\x1b[\x1b[6n\x1b]7;file:///cancel\x18!\x1b]22;pointer\x07\x1b[?1006h\x1b[?2026hhello\x1b[?2026l";
    let mut baseline = Screen::new(Size(40, 4));
    let bytes = source.as_bytes();
    let replies = baseline.feed(bytes).1;
    assert_eq!(replies, b"\x1b[1;6R\x1b[1;6R");
    assert_eq!(baseline.directory(), Some("/a b"));
    let frame = |s: &Screen| View::new(1).update(s).unwrap().unwrap();
    let expected = frame(&baseline);
    for width in 1..bytes.len() {
        let mut screen = Screen::new(Size(40, 4));
        let answers = bytes
            .chunks(width)
            .flat_map(|part| screen.feed(part).1)
            .collect::<Vec<_>>();
        assert_eq!(answers, replies, "width {width}");
        assert_eq!(screen.directory(), baseline.directory());
        assert_eq!(frame(&screen), expected, "width {width}");
    }
}

#[test]
fn records_and_checkpoints_validate_their_own_versions() {
    use harnium_terminal::{Body, CHECKPOINT_VERSION, RECORD_VERSION, Record};
    let mut data = Screen::new(Size(20, 3)).checkpoint().unwrap();
    assert_eq!(data[0], CHECKPOINT_VERSION);
    data[0] += 1;
    assert!(Screen::restore(&data).is_err());
    let mut record = vec![];
    Record {
        seq: 3,
        micros: 42,
        body: Body::Checkpoint(data),
    }
    .write(&mut record)
    .unwrap();
    assert_eq!(record[0], RECORD_VERSION);
    assert_eq!(Record::read(&record[..]).unwrap().seq, 3);
    record[0] += 1;
    assert!(Record::read(&record[..]).is_err());
}

#[test]
fn clipboard_is_a_transient_viewer_request() {
    use harnium_terminal::{Screen, Size};
    let mut screen = Screen::new(Size(40, 8));
    let copy = b"\x1b]52;c;Q09QWQ==\x07";
    screen.feed(copy);
    assert_eq!(screen.take_clipboard_request(), None);
    screen.set_clipboard_requests(true);
    screen.feed(&copy[..8]);
    let checkpoint = screen.checkpoint().unwrap();
    screen.set_clipboard_requests(true);
    screen.feed(&copy[8..]);
    let mut restored = Screen::restore(&checkpoint).unwrap();
    restored.set_clipboard_requests(true);
    restored.feed(&copy[8..]);
    assert_eq!(restored.take_clipboard_request(), None);
    let mut restored = Screen::restore(&screen.checkpoint().unwrap()).unwrap();
    assert_eq!(restored.take_clipboard_request(), None);
    assert_eq!(screen.take_clipboard_request().as_deref(), Some("COPY"));
    assert_eq!(screen.take_clipboard_request(), None);
    for input in ["52;c;?", "52;p;Q09QWQ==", "52;c;!", "52;c;"] {
        assert!(
            screen
                .feed(format!("\x1b]{input}\x07").as_bytes())
                .1
                .is_empty()
        );
        assert_eq!(screen.take_clipboard_request(), None);
    }
    screen.feed(copy);
    screen.set_clipboard_requests(false);
    assert_eq!(screen.take_clipboard_request(), None);
    screen.set_clipboard_requests(true);
    screen.feed(format!("\x1b]52;c;{}\x07", "QUFB".repeat(22000)).as_bytes());
    assert_eq!(screen.take_clipboard_request(), None);
}

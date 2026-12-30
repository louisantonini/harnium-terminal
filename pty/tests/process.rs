use harnium_pty::{Event, Pty};
use std::{
    process::Command,
    sync::mpsc::{self, Receiver},
    time::Duration,
};

fn spawn(script: &str) -> (Pty, Receiver<Event>) {
    let (tx, rx) = mpsc::channel();
    let mut command = Command::new("/bin/sh");
    command.args(["-c", script]);
    let p = Pty::spawn(command, (80, 24), move |event| tx.send(event).is_ok()).unwrap();
    (p, rx)
}

fn read_until(rx: &Receiver<Event>, end: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    while !bytes.ends_with(end) {
        match rx.recv_timeout(Duration::from_secs(5)).unwrap() {
            Event::Output(b) => bytes.extend(b),
            _ => panic!("unexpected end of output {bytes:?}"),
        }
    }
    bytes
}

#[test]
fn raw_bytes_resize_and_ordered_delivery() {
    let (p, rx) =
        spawn("stty raw -echo; printf ready; dd bs=1 count=5 2>/dev/null; stty size; printf done");
    read_until(&rx, b"ready");
    p.resize((97, 31)).unwrap();
    let (tx, receipt) = mpsc::channel();
    p.transaction(
        |w| {
            assert_eq!(w.attributes()?.c_lflag & libc::ICANON, 0);
            w.write(&[0, 255])?;
            std::thread::sleep(Duration::from_millis(10));
            w.write(b"\r")
        },
        move |r| tx.send(r).unwrap(),
    )
    .unwrap();
    p.write(b"ab".to_vec()).unwrap();
    receipt
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .unwrap();
    assert_eq!(read_until(&rx, b"done"), b"\0\xff\rab31 97\ndone");
    assert!(matches!(
        rx.recv_timeout(Duration::from_secs(5)),
        Ok(Event::Exit(0))
    ));
}

#[test]
fn bounded_writer_and_termination() {
    let (p, rx) = spawn("printf ready; exec cat");
    read_until(&rx, b"ready");
    let (tx, gate) = mpsc::channel();
    let (started, wait) = mpsc::channel();
    p.transaction(
        move |_| {
            started.send(()).unwrap();
            gate.recv_timeout(Duration::from_secs(5))?;
            Ok(())
        },
        |_| {},
    )
    .unwrap();
    wait.recv_timeout(Duration::from_secs(5)).unwrap();
    for _ in 0..128 {
        p.write(Vec::new()).unwrap();
    }
    assert!(p.write(vec![1]).is_err());
    tx.send(()).unwrap();
    p.terminate();
    assert!(matches!(
        rx.recv_timeout(Duration::from_secs(5)),
        Ok(Event::Exit(_))
    ));
}

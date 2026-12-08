use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::thread::JoinHandle;

use super::*;
use crate::playback::protocol::{put_integer, put_message, request};

fn model(product_id: &str) -> &'static Model {
    super::super::model(product_id).expect("a supported product ID")
}

#[test]
fn usb_identity_requires_the_matching_device_product_and_transaction() {
    for (id, product) in [
        ("1011", "PANO"),
        ("1021", "PASE"),
        ("1031", "PAWB"),
        ("1041", "Stage"),
        ("1051", "Tryx Holo"),
        ("1061", "PANORAMA SE"),
        ("1071", "PASEV2"),
        ("10a1", "PANORAMA WB"),
        ("10b1", "PANORAMA"),
        ("2011", "TURRIS 620"),
    ] {
        let mut info = Vec::new();
        put_message(&mut info, 4, product.as_bytes());
        let frame = request(1, 21, 500, &info);
        assert!(
            verify_device_reply(model(id), 21, &frame[8..])
                .unwrap()
                .is_some(),
            "{id}"
        );
        assert!(
            verify_device_reply(model(id), 22, &frame[8..])
                .unwrap()
                .is_none()
        );
    }

    for info in [
        b"\x22\x04PANO".as_slice(),
        b"\x22\x01X",
        b"\x22\x04PASE\x22\x04PASE",
        b"\x1a\x01X",
    ] {
        let frame = request(1, 21, 500, info);
        assert!(verify_device_reply(model("1021"), 21, &frame[8..]).is_err());
    }
}

#[test]
fn system_identity_requires_the_matching_product_and_screen_size() {
    let response = |product: &str, width, height| {
        let mut size = Vec::new();
        put_integer(&mut size, 1, width);
        put_integer(&mut size, 2, height);
        let mut system = Vec::new();
        put_message(&mut system, 1, product.as_bytes());
        put_message(&mut system, 12, &size);
        request(1, 21, 502, &system)
    };
    let frame = response("STAGE", 1440, 720);
    assert!(
        verify_system_reply(model("1041"), 21, &frame[8..])
            .unwrap()
            .is_some()
    );
    assert!(
        verify_system_reply(model("1041"), 22, &frame[8..])
            .unwrap()
            .is_none()
    );
    assert!(verify_system_reply(model("1051"), 21, &frame[8..]).is_err());
    let frame = response("STAGE", 640, 480);
    assert!(verify_system_reply(model("1041"), 21, &frame[8..]).is_err());
}

#[test]
fn candidate_selection_skips_failures_and_rejects_multiple_verified_displays() {
    assert_eq!(
        unique_verified([Err("timed out".into()), Ok(1), Err("wrong product".into())].into_iter()),
        Ok(1)
    );
    let ambiguous = unique_verified([Ok(1), Ok(2)].into_iter()).unwrap_err();
    assert!(ambiguous.message().contains("More than one TRYX display"));
    assert_eq!(
        unique_verified::<u8>([Err("USB identity mismatch".into())].into_iter()),
        Err("USB identity mismatch".into())
    );
}

/// A display in memory. The test sends the display's replies. Dropping the
/// sender unplugs the display.
struct Memory {
    replies: Mutex<Option<Receiver<Vec<u8>>>>,
}

struct MemoryReader {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for MemoryReader {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Transport for Memory {
    fn write(&self, _: &[u8], _: Instant) -> Result<()> {
        Ok(())
    }

    fn start_reader(self: Arc<Self>, mut sink: FrameSink) -> Result<Box<dyn Send>> {
        let replies = self.replies.lock().unwrap().take().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let thread = std::thread::spawn(move || {
            while !stopped.load(Ordering::Relaxed) {
                match replies.recv_timeout(Duration::from_millis(10)) {
                    Ok(bytes) if !sink(Ok(&bytes)) => return,
                    Ok(_) | Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => {
                        sink(Err("The display disconnected.".into()));
                        return;
                    }
                }
            }
        });
        Ok(Box::new(MemoryReader {
            stop,
            thread: Some(thread),
        }))
    }
}

fn fake_display() -> (Sender<Vec<u8>>, Session) {
    let (device, replies) = mpsc::channel();
    let transport = Arc::new(Memory {
        replies: Mutex::new(Some(replies)),
    });
    let session = Session::attach(transport, model("1021"), String::new()).unwrap();
    (device, session)
}

fn device_info_frame(track: u64) -> Vec<u8> {
    let mut info = Vec::new();
    put_message(&mut info, 4, b"PASE");
    request(1, track, 500, &info)
}

#[test]
fn keepalive_runs_tick_at_the_instants_it_returns() {
    let (_device, mut session) = fake_display();
    let mut ticks = 0;
    session
        .keepalive(
            Some(1),
            0,
            || false,
            || {},
            |_| {
                ticks += 1;
                Ok(Some(Instant::now() + Duration::from_millis(200)))
            },
        )
        .unwrap();
    // One tick at the start, then one every 200 ms for a second, between
    // the 2 second pings.
    assert!((5..=7).contains(&ticks), "{ticks} ticks");
}

#[test]
fn keepalive_stops_ticking_after_none() {
    let (_device, mut session) = fake_display();
    let mut ticks = 0;
    session
        .keepalive(
            Some(1),
            0,
            || false,
            || {},
            |_| {
                ticks += 1;
                Ok(None)
            },
        )
        .unwrap();
    assert_eq!(ticks, 1);
}

#[test]
fn keepalive_fails_when_tick_fails() {
    let (_device, mut session) = fake_display();
    let result = session.keepalive(Some(1), 0, || false, || {}, |_| Err("broken".into()));
    assert!(result.is_err());
}

#[test]
fn the_link_keeps_reading_while_no_request_is_running() {
    let (device, session) = fake_display();
    // Nothing on the host side is waiting for this frame. The reader must
    // still collect it, which proves a read stays pending between requests.
    device.send(request(0, 0, 410, b"\x08\x00")).unwrap();
    let frame = session
        .frames
        .recv_timeout(Duration::from_secs(2))
        .expect("the reader collected the idle frame")
        .unwrap();
    assert_eq!(frame, request(0, 0, 410, b"\x08\x00")[8..]);
}

#[test]
fn exchanges_skip_unrelated_frames_and_match_their_own_transaction() {
    let (device, mut session) = fake_display();
    let mut stream = device_info_frame(5);
    stream.extend(device_info_frame(21));
    // Split the stream inside a frame, as USB reads can.
    let (head, tail) = stream.split_at(13);
    device.send(head.to_vec()).unwrap();
    device.send(tail.to_vec()).unwrap();
    let info = session
        .exchange(Query::DeviceInfo.request(21), |payload| {
            verify_device_reply(model("1021"), 21, payload)
        })
        .unwrap();
    assert_eq!(info.product(), "PASE");
    assert!(
        session
            .exchange_optional(
                Query::DeviceInfo.request(22),
                Duration::from_millis(50),
                |payload| verify_device_reply(model("1021"), 22, payload)
            )
            .unwrap()
            .is_none()
    );
}

#[test]
fn a_lost_link_fails_the_request_without_waiting_for_its_deadline() {
    let (device, mut session) = fake_display();
    drop(device);
    let started = Instant::now();
    let error = session
        .exchange_optional(
            Query::DeviceInfo.request(21),
            Duration::from_secs(5),
            |payload| verify_device_reply(model("1021"), 21, payload),
        )
        .unwrap_err();
    assert!(started.elapsed() < Duration::from_secs(2), "{error}");
}

#[test]
fn a_corrupt_stream_fails_the_request() {
    let (device, mut session) = fake_display();
    device.send(b"NOPE\x01\x00\x00\x00\x00".to_vec()).unwrap();
    let error = session
        .exchange_optional(
            Query::DeviceInfo.request(21),
            Duration::from_secs(5),
            |payload| verify_device_reply(model("1021"), 21, payload),
        )
        .unwrap_err();
    assert!(error.message().contains("out of sync"), "{error}");
}

#[test]
fn closing_a_session_stops_its_reader_promptly() {
    let (_device, session) = fake_display();
    let started = Instant::now();
    drop(session);
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[test]
fn frames_are_reassembled_across_and_within_reads() {
    let first = request(1, 21, 500, b"\x22\x04PASE");
    let second = request(0, 0, 410, b"\x08\x00");
    let mut stream = first.clone();
    stream.extend(&second);
    let mut frames = FrameReader::default();
    let (head, tail) = stream.split_at(5);
    assert!(frames.push(head).unwrap().is_empty());
    assert_eq!(
        frames.push(tail).unwrap(),
        [first[8..].to_vec(), second[8..].to_vec()]
    );
    assert!(
        FrameReader::default()
            .push(b"NOPE\x01\x00\x00\x00\x00")
            .is_err()
    );
    let oversized = [b"TRYX".as_slice(), &(MAX_PAYLOAD as u32 + 1).to_le_bytes()].concat();
    assert!(FrameReader::default().push(&oversized).is_err());
}

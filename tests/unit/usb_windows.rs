use std::fs::File;
use std::io::{Read, Write};
use std::sync::mpsc;

use windows_sys::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;
use windows_sys::Win32::System::Pipes::{CreateNamedPipeW, PIPE_TYPE_BYTE, PIPE_WAIT};

use super::*;

/// A device on a named pipe, opened like a real display. The returned file
/// is the display's end.
fn fake_display(name: &str) -> (File, Arc<Device>) {
    let pipe = format!(
        r"\\.\pipe\RustyKanali.UsbTest.{name}.{}",
        std::process::id()
    );
    let path: Vec<u16> = pipe.encode_utf16().chain([0]).collect();
    let device = unsafe {
        CreateNamedPipeW(
            path.as_ptr(),
            PIPE_ACCESS_DUPLEX,
            PIPE_TYPE_BYTE | PIPE_WAIT,
            1,
            64 * 1024,
            64 * 1024,
            0,
            ptr::null(),
        )
    };
    assert_ne!(
        device,
        INVALID_HANDLE_VALUE,
        "{}",
        io::Error::last_os_error()
    );
    let device = unsafe { File::from_raw_handle(device) };
    let handle = unsafe {
        CreateFileW(
            path.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            0,
            ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED,
            ptr::null_mut(),
        )
    };
    assert_ne!(
        handle,
        INVALID_HANDLE_VALUE,
        "{}",
        io::Error::last_os_error()
    );
    let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
    (device, Arc::new(Device(Arc::new(handle))))
}

/// Starts the reader and forwards what it reads.
fn read(device: &Arc<Device>) -> (Box<dyn Send>, mpsc::Receiver<Result<Vec<u8>>>) {
    let (sender, received) = mpsc::channel();
    let reader = Arc::clone(device)
        .start_reader(Box::new(move |read| {
            sender.send(read.map(<[u8]>::to_vec)).is_ok()
        }))
        .unwrap();
    (reader, received)
}

#[test]
fn the_reader_keeps_a_read_pending_without_requests() {
    let (mut display, device) = fake_display("Idle");
    let (_reader, received) = read(&device);
    display.write_all(b"TRYX").unwrap();
    let bytes = received
        .recv_timeout(Duration::from_secs(2))
        .expect("the reader collected the bytes")
        .unwrap();
    assert_eq!(bytes, b"TRYX");
}

#[test]
fn writes_reach_the_display() {
    let (mut display, device) = fake_display("Write");
    device
        .write(b"frame", Instant::now() + Duration::from_secs(2))
        .unwrap();
    let mut bytes = [0; 5];
    display.read_exact(&mut bytes).unwrap();
    assert_eq!(&bytes, b"frame");
}

#[test]
fn a_lost_link_reports_an_error() {
    let (display, device) = fake_display("Lost");
    let (_reader, received) = read(&device);
    drop(display);
    let read = received
        .recv_timeout(Duration::from_secs(2))
        .expect("the reader reported the lost link");
    assert!(read.is_err());
}

#[test]
fn dropping_the_reader_stops_it_promptly() {
    let (_display, device) = fake_display("Close");
    let (reader, _received) = read(&device);
    let started = Instant::now();
    drop(reader);
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[test]
fn empty_reads_back_off_to_a_bounded_interval() {
    let mut delay = EMPTY_READ_MIN;
    let mut seen = Vec::new();
    for _ in 0..6 {
        seen.push(delay.as_millis());
        delay = next_empty_read_delay(delay);
    }
    assert_eq!(seen, [20, 40, 80, 160, 200, 200]);
}

#[test]
fn keys_are_tryx_interface_paths() {
    assert!(valid_key(
        r"\\?\usb#vid_391a&pid_1021#5&1&0&2#{28d78fad-5a12-11d1-ae5b-0000f803a8c2}"
    ));
    assert!(!valid_key(r"\\?\usb#vid_046d&pid_1021#5"));
}

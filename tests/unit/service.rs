use super::*;

#[test]
fn local_pipe_handles_repeated_clients() {
    let name = format!(r"\\.\pipe\RustyKanali.Test.{}", std::process::id());
    let mut server = server(&name).unwrap();
    let receiver = std::thread::spawn(move || {
        let (send, receive) = mpsc::sync_channel::<Job>(1);
        let worker = std::thread::spawn(move || {
            let (action, complete) = receive.recv_timeout(Duration::from_secs(5)).unwrap();
            assert!(matches!(action, Action::Stop));
            complete.send(Ok(String::new())).unwrap();
            let (action, complete) = receive.recv_timeout(Duration::from_secs(5)).unwrap();
            assert!(matches!(action, Action::Restore));
            complete.send(Ok(String::new())).unwrap();
        });
        for _ in 0..4 {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !wait_for_client(&server).unwrap() {
                assert!(Instant::now() < deadline);
                std::thread::sleep(TICK);
            }
            let result = handle_client(&mut server, &send).unwrap();
            reply(&mut server, result);
            let mut probe = [0];
            let _ = read_pipe(&mut server, &mut probe, deadline);
            unsafe {
                DisconnectNamedPipe(server.as_raw_handle());
            }
        }
        worker.join().unwrap();
    });
    let mut client = connect(&name, std::process::id()).unwrap();
    client.write_all(&[2, 0, 0, 0, 0, 0, 0]).unwrap();
    let mut length = [0; 2];
    client.read_exact(&mut length).unwrap();
    assert_eq!(length, [0; 2]);
    client.write_all(&[0]).unwrap();
    drop(client);

    let mut client = connect(&name, std::process::id()).unwrap();
    client.write_all(&header(7, 0, false, 0)).unwrap();
    assert_eq!(read_reply(client).unwrap(), "");

    let mut client = connect(&name, std::process::id()).unwrap();
    client.write_all(&header(9, 0, false, 0)).unwrap();
    assert_eq!(read_reply(client).unwrap(), "");

    let mut client = connect(&name, std::process::id()).unwrap();
    client.write_all(&[99, 0, 0, 0, 0, 0, 0]).unwrap();
    client.read_exact(&mut length).unwrap();
    let mut error = vec![0; usize::from(u16::from_le_bytes(length))];
    client.read_exact(&mut error).unwrap();
    assert_eq!(error, b"Unsupported playback service request.");
    client.write_all(&[0]).unwrap();
    drop(client);
    receiver.join().unwrap();
}

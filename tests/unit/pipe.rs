use super::*;
use crate::windows::usbprint::{DisplayList, VerifiedDisplay};

/// Smoke test against the installed service: `cargo test -- --ignored
/// the_installed_service`. It only reads, so playback continues.
#[test]
#[ignore = "needs the installed service and a connected display"]
fn the_installed_service_reports_its_display() {
    let pid = crate::windows::service::installed_pid()
        .unwrap()
        .expect("the service is running");
    // The test binary has its own build ID, so only the format is checked.
    let build = call(pid, &Request::BuildId).unwrap().into_build().unwrap();
    assert!(build.starts_with("RustyKanali "), "{build}");
    println!("{build}");
    let status = call(pid, &Request::ReadDisplay)
        .unwrap()
        .into_display()
        .unwrap();
    println!("{status:#?}");
}

fn test_pipe(name: &str) -> String {
    format!(r"\\.\pipe\RustyKanali.Test.{name}.{}", std::process::id())
}

#[test]
fn the_server_answers_clients_one_after_another() {
    let name = test_pipe("Serve");
    let server = Server::create(&name).unwrap();
    let stop = Event::new().unwrap();
    let stopper = stop.try_clone().unwrap();
    let target = r"\\?\usb#vid_391a&pid_1021#display".to_owned();
    let list = DisplayList {
        selected: None,
        active: Some(target.clone()),
        verified: vec![VerifiedDisplay {
            id: "1021".into(),
            key: target.clone(),
        }],
    };
    let served = list.clone();
    let selected = target.clone();
    let serving = std::thread::spawn(move || {
        let mut seen = Vec::new();
        server
            .serve(&stop, |request| {
                seen.push(request.name());
                Some(match request {
                    Request::Stop => Ok(Response::Done),
                    Request::ListDisplays => Ok(Response::Displays(served.clone())),
                    Request::SelectDisplay(key) if key == selected => Ok(Response::Done),
                    _ => Err("Unexpected request.".into()),
                })
            })
            .unwrap();
        seen
    });

    let pid = std::process::id();
    assert_eq!(call_pipe(&name, pid, &Request::Stop), Ok(Response::Done));
    assert_eq!(
        call_pipe(&name, pid, &Request::ListDisplays),
        Ok(Response::Displays(list))
    );
    assert_eq!(
        call_pipe(&name, pid, &Request::SelectDisplay(target)),
        Ok(Response::Done)
    );
    assert_eq!(
        call_pipe(&name, pid, &Request::Restore),
        Err("Unexpected request.".into())
    );

    // A malformed request gets an error reply instead of a dropped connection.
    let mut client = connect(&name, pid).unwrap();
    client.write_all(&[99, 0, 0, 0, 0]).unwrap();
    let Some(Message::Reply(Err(error))) = Message::read_from(&mut client).unwrap() else {
        panic!("expected an error reply");
    };
    assert!(
        error.message().contains("invalid playback request"),
        "{error}"
    );
    client.write_all(&[ACKNOWLEDGE]).unwrap();
    drop(client);

    stopper.set();
    assert_eq!(
        serving.join().unwrap(),
        [
            "stop playback",
            "list displays",
            "select display",
            "restore playback"
        ]
    );
}

#[test]
fn clients_reject_a_pipe_owned_by_another_process() {
    let name = test_pipe("Owner");
    let server = Server::create(&name).unwrap();
    let error = call_pipe(&name, std::process::id() + 1, &Request::BuildId).unwrap_err();
    assert!(error.message().contains("not owned"), "{error}");
    drop(server);
}

#[test]
fn a_second_server_cannot_take_over_the_pipe_name() {
    let name = test_pipe("Unique");
    let _first = Server::create(&name).unwrap();
    assert!(Server::create(&name).is_err());
}

#[test]
fn setting_the_stop_event_ends_the_server() {
    let name = test_pipe("Stop");
    let server = Server::create(&name).unwrap();
    let stop = Event::new().unwrap();
    stop.set();
    server.serve(&stop, |_| None).unwrap();
}

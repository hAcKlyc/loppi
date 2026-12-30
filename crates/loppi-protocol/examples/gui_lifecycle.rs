//! Integration driver for the exact GUI IPC/exit path (isolated LOPPI_DATA_DIR).
fn main() {
    #[cfg(windows)]
    if let Err(error) = loppi_protocol::platform::initialize_process() {
        eprintln!("GUI lifecycle driver initialization failed: {error}");
        std::process::exit(1);
    }
    let result = if std::env::args().nth(1).as_deref() == Some("expected-core") {
        println!(
            "{}",
            serde_json::to_string(&loppi_protocol::build_info("core")).unwrap()
        );
        Ok(())
    } else if std::env::args().nth(1).as_deref() == Some("cancel-startup") {
        exercise_cancel_startup(false)
    } else if std::env::args().nth(1).as_deref() == Some("quit-handoff") {
        exercise_cancel_startup(true)
    } else if std::env::args().nth(1).as_deref() == Some("disconnect") {
        exercise_disconnect()
    } else if std::env::args().nth(1).as_deref() == Some("slow-export") {
        exercise_slow_export()
    } else if std::env::args().nth(1).as_deref() == Some("uncertain") {
        exercise_unconfirmed()
    } else if std::env::args().nth(1).as_deref() == Some("update-abort") {
        loppi_protocol::quit_gui_core().and_then(|()| {
            assert!(
                loppi_protocol::send_from(
                    loppi_protocol::ClientKind::Gui,
                    loppi_protocol::Request::Status
                )
                .is_err()
            );
            loppi_protocol::resume_gui_core()?;
            loppi_protocol::send_from(
                loppi_protocol::ClientKind::Gui,
                loppi_protocol::Request::Status,
            )?;
            loppi_protocol::quit_gui_core()
        })
    } else if std::env::args().nth(1).as_deref() == Some("quit") {
        loppi_protocol::quit_gui_core().and_then(|()| {
            assert!(
                loppi_protocol::send_from(
                    loppi_protocol::ClientKind::Gui,
                    loppi_protocol::Request::Status
                )
                .is_err()
            );
            Ok(())
        })
    } else {
        let inspect = std::env::args().nth(1).as_deref() == Some("inspect");
        let request = match std::env::args().nth(1).as_deref() {
            Some("opened") => loppi_protocol::Request::AppOpened,
            Some("inspect") => loppi_protocol::Request::Lifecycle {
                action: loppi_protocol::LifecycleAction::Inspect,
            },
            _ => loppi_protocol::Request::Status,
        };
        let reply = if inspect {
            loppi_protocol::send_existing(loppi_protocol::ClientKind::Gui, request)
        } else {
            loppi_protocol::send_from(loppi_protocol::ClientKind::Gui, request)
        };
        reply.map(|response| println!("{}", serde_json::to_string(&response).unwrap()))
    };
    if let Err(error) = result {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

fn exercise_cancel_startup(handoff: bool) -> Result<(), String> {
    use loppi_protocol::*;
    use std::time::{Duration, Instant};
    let marker =
        std::path::PathBuf::from(std::env::var_os("LOPPI_DATA_DIR").unwrap()).join("connected");
    let task = std::thread::spawn(|| send_from(ClientKind::Gui, Request::AppOpened));
    let deadline = Instant::now() + Duration::from_secs(5);
    while !marker.exists() {
        assert!(Instant::now() < deadline && !task.is_finished());
        std::thread::sleep(Duration::from_millis(5));
    }
    let start = Instant::now();
    quit_gui_core()?;
    assert!(task.join().unwrap().is_err());
    if !handoff {
        assert!(start.elapsed() < Duration::from_secs(1));
    }
    assert!(!check_gui_owner()?);
    Ok(())
}

fn exercise_disconnect() -> Result<(), String> {
    use loppi_protocol::*;
    let dir = data_dir()?;
    let barrier = std::sync::Barrier::new(8);
    let wave = |success: bool| {
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    barrier.wait();
                    let reply = send_from(ClientKind::Gui, Request::Status);
                    assert_eq!(
                        matches!(reply, Ok(Response::Status { .. })),
                        success,
                        "{reply:?}"
                    );
                });
            }
        })
    };
    wave(true);
    send_existing(ClientKind::Gui, Request::Quit)?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while socket_path()?.exists() {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(!check_gui_owner()?);
    // The process-local session is still ready. All eight requests must
    // share the same failed launch, including callers arriving just after it.
    std::fs::write(dir.join("fail"), []).unwrap();
    for round in 0..20 {
        retry_gui_connection()?;
        wave(false);
        wave(false);
        assert_eq!(
            std::fs::read_to_string(dir.join("attempts"))
                .unwrap()
                .lines()
                .count(),
            round + 2
        );
    }
    std::fs::remove_file(dir.join("fail")).unwrap();
    let start = std::time::Instant::now();
    retry_gui_connection()?;
    wave(true);
    println!("recovered_ms={}", start.elapsed().as_millis());
    assert!(start.elapsed().as_secs() < 10);
    quit_gui_core()?;
    assert!(!check_gui_owner()?);
    Ok(())
}

fn exercise_unconfirmed() -> Result<(), String> {
    use loppi_protocol::*;
    for _ in 0..20 {
        assert!(quit_gui_core().is_err());
        assert!(send_from(ClientKind::Gui, Request::Status).is_err());
        let alive = check_gui_owner()?;
        if std::env::var_os("EXPECT_STOPPED").is_some() {
            assert!(!alive);
            return Ok(());
        }
        assert!(alive);
        resume_gui_core()?;
        // Only a lifecycle inspection. No AppOpened activations.
        assert!(check_gui_owner()?);
    }
    Ok(())
}

// The harness delays the response to a real export in a disposable directory.
// The first GUI action must freeze new work without waiting on the export lease.
fn exercise_slow_export() -> Result<(), String> {
    use loppi_protocol::*;
    use std::time::{Duration, Instant};
    let dir = data_dir()?;
    let destination = dir.join("fixture.tar");
    let task = std::thread::spawn(move || {
        send_from(
            ClientKind::Gui,
            Request::ExportRange {
                from_ms: 1,
                to_ms: 10000,
                sources: EventSources::Both,
                include_audio: true,
                include_screenshots: false,
                destination,
            },
        )
    });
    let deadline = Instant::now() + Duration::from_secs(8);
    while !dir.join("export-in-flight").is_file() {
        if task.is_finished() || Instant::now() > deadline {
            return Err("GUI export did not reach test transport".into());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let start = Instant::now();
    freeze_gui_requests();
    assert!(send_from(ClientKind::Gui, Request::Status).is_err());
    let frozen = start.elapsed();
    assert!(frozen < Duration::from_millis(200));
    std::fs::write(dir.join("frozen"), []).map_err(|e| e.to_string())?;
    quit_gui_core()?;
    assert!(matches!(
        task.join().unwrap()?,
        Response::ExportComplete { .. }
    ));
    assert!(start.elapsed() >= Duration::from_secs(2));
    println!(
        "freeze_us={} drain_ms={}",
        frozen.as_micros(),
        start.elapsed().as_millis()
    );
    Ok(())
}

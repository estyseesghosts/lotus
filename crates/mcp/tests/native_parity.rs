use std::collections::BTreeMap;
use std::path::PathBuf;

use base64::Engine;
use lotus_mcp::tool_arguments::{
    AdvanceArgs, CaptureImageArgs, ControlArgs, ControlOperation, CreateArgs, KindArg, SessionArgs,
};
use lotus_mcp::LotusServer;
use lotus_protocol::envelope::SessionUuid;
use lotus_session::native_session::NativeSession;
use lotus_session::supervisor::HostConfig;
use rmcp::handler::server::wrapper::Parameters;

fn create(asset: &str) -> CreateArgs {
    CreateArgs {
        kind: KindArg::Secondary,
        card: None,
        asset: Some(asset.into()),
    }
}

/// Live parity fixture (G3): a reference native session and an MCP
/// server over the same worker binary, profile-matched, plus the
/// read-only server for the denial check.
struct ParityFixture {
    root: PathBuf,
    fixture: PathBuf,
    reference: NativeSession,
    denied: LotusServer,
    server: LotusServer,
}

async fn open_parity_fixture() -> ParityFixture {
    let worker = PathBuf::from(std::env::var_os("LOTUS_NATIVE_WORKER").expect("native executable"));
    let fixture = PathBuf::from(std::env::var_os("LOTUS_FIXTURE").expect("homebrew fixture"));
    let root = std::env::temp_dir().join(format!("lotus-mcp-{}", SessionUuid::generate()));
    let mut reference = NativeSession::spawn(&worker, &root.join("reference"))
        .await
        .expect("shared native API");
    let mut config = HostConfig::new(worker.clone(), root.join("mcp"));
    config.assets = BTreeMap::from([("fixture".into(), fixture.clone())]);
    config.allow_control = true;
    // Both captures must use the same renderer and host-independent HLE timing.
    config.prefer_vulkan = false;
    if reference
        .features()
        .contains(lotus_protocol::capabilities::feature::DETERMINISTIC_ASYNC)
    {
        config.profile.insert(
            "deterministic_async_operations".into(),
            lotus_protocol::debug::SettingValue::Boolean(true),
        );
        lotus_session::native_session::apply_profile(&mut reference, &config.profile)
            .await
            .expect("matching worker profile");
    }
    let mut read_only = config.clone();
    read_only.allow_control = false;
    let denied = LotusServer::configured(read_only, BTreeMap::new()).expect("read-only server");
    let server = LotusServer::configured(config, BTreeMap::new()).expect("configured server");
    ParityFixture {
        root,
        fixture,
        reference,
        denied,
        server,
    }
}

async fn close_parity(mut fx: ParityFixture) {
    fx.reference.stop().await.expect("reference shutdown");
    std::fs::remove_dir_all(&fx.root).expect("closed process roots");
}

async fn create_owned_session(server: &LotusServer) -> String {
    let created = server
        .lotus_create_session(Parameters(create("fixture")))
        .await;
    assert_ne!(
        created.is_error,
        Some(true),
        "create failed: {:?}",
        created.content
    );
    let data: serde_json::Value =
        serde_json::from_str(&created.content[0].as_text().expect("tool JSON").text)
            .expect("session result");
    data["session"].as_str().expect("owned session").to_string()
}

#[tokio::test]
#[ignore = "requires external native worker and homebrew fixture"]
async fn read_only_server_refuses_create() {
    let fx = open_parity_fixture().await;
    assert_eq!(
        fx.denied
            .lotus_create_session(Parameters(create("fixture")))
            .await
            .is_error,
        Some(true),
        "read-only server refuses create"
    );
    close_parity(fx).await;
}

#[tokio::test]
#[ignore = "requires external native worker and homebrew fixture"]
async fn create_refuses_host_path_and_unowned_status() {
    let fx = open_parity_fixture().await;
    assert_eq!(
        fx.server
            .lotus_create_session(Parameters(create(&fx.fixture.display().to_string())))
            .await
            .is_error,
        Some(true),
        "create by host path is refused"
    );
    let session = create_owned_session(&fx.server).await;
    assert_eq!(
        fx.server
            .lotus_session_status(Parameters(SessionArgs {
                session: "unowned".into()
            }))
            .await
            .is_error,
        Some(true),
        "status of an unowned session is refused"
    );
    assert!(!session.is_empty(), "created session id is present");
    close_parity(fx).await;
}

#[tokio::test]
#[ignore = "requires external native worker and homebrew fixture"]
async fn capture_matches_reference_pixels() {
    let fx = open_parity_fixture().await;
    let session = create_owned_session(&fx.server).await;
    assert_ne!(
        fx.server
            .lotus_run_until(Parameters(AdvanceArgs {
                session: session.clone(),
                frames: 60
            }))
            .await
            .is_error,
        Some(true),
        "run_until failed"
    );
    let capture = fx
        .server
        .lotus_capture(Parameters(SessionArgs {
            session: session.clone(),
        }))
        .await;
    assert_eq!(capture.content.len(), 2, "one resource link per screen");
    let mut reference = fx.reference;
    reference.load(&fx.fixture).await.expect("same content");
    reference.advance(60).await.expect("same checkpoint");
    let frames = lotus_session::native_session::capture(&mut reference)
        .await
        .expect("reference pixels");
    for (index, link) in capture.content.iter().enumerate() {
        let resource = link
            .as_resource_link()
            .expect("artifact resource, no inline image");
        let bytes = fx
            .server
            .resource_bytes(&resource.uri)
            .await
            .expect("scoped resource");
        assert!(bytes == frames[index].bgra, "raw resource pixels differ");
    }
    let fx = ParityFixture { reference, ..fx };
    close_parity(fx).await;
}

#[tokio::test]
#[ignore = "requires external native worker and homebrew fixture"]
async fn capture_image_scales_match_raw_pixels() {
    let fx = open_parity_fixture().await;
    let session = create_owned_session(&fx.server).await;
    assert_ne!(
        fx.server
            .lotus_run_until(Parameters(AdvanceArgs {
                session: session.clone(),
                frames: 60
            }))
            .await
            .is_error,
        Some(true),
        "run_until failed"
    );
    for scale in [1, 2] {
        let capture = fx
            .server
            .lotus_capture_image(Parameters(CaptureImageArgs {
                session: session.clone(),
                scale: Some(scale),
            }))
            .await;
        assert_ne!(capture.is_error, Some(true), "{:?}", capture.content);
        assert_eq!(
            capture.content.len(),
            4,
            "text + two screens at scale {scale}"
        );
        let frames = fx
            .server
            .host()
            .unwrap()
            .session_registry()
            .capture_frames(&session, scale)
            .await
            .expect("raw pixels from the same paused worker");
        for (image, frame) in capture.content.iter().skip(1).step_by(2).zip(frames) {
            let image = image.as_image().expect("inline image");
            assert_eq!(image.mime_type, "image/png", "inline image is PNG");
            let encoded = base64::engine::general_purpose::STANDARD
                .decode(&image.data)
                .unwrap();
            let mut reader = png::Decoder::new(encoded.as_slice()).read_info().unwrap();
            let mut rgba = vec![0; reader.output_buffer_size()];
            let info = reader.next_frame(&mut rgba).unwrap();
            assert_eq!(
                (info.width, info.height),
                (frame.lease.width, frame.lease.height),
                "screenshot dimensions match the lease"
            );
            for pixel in rgba.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
            }
            assert!(
                rgba == frame.bgra,
                "{} screenshot pixels differ",
                frame.lease.screen
            );
        }
    }
    close_parity(fx).await;
}

#[tokio::test]
#[ignore = "requires external native worker and homebrew fixture"]
async fn unowned_capture_and_traversal_refused_and_stop_works() {
    let fx = open_parity_fixture().await;
    let session = create_owned_session(&fx.server).await;
    assert_eq!(
        fx.server
            .lotus_capture_image(Parameters(CaptureImageArgs {
                session: "unowned".into(),
                scale: None,
            }))
            .await
            .is_error,
        Some(true),
        "capture of an unowned session is refused"
    );
    assert!(
        fx.server
            .resource_bytes("lotus://artifact/../../worker.stderr.log")
            .await
            .is_err(),
        "artifact path traversal is refused"
    );
    assert_ne!(
        fx.server
            .lotus_control(Parameters(ControlArgs {
                session,
                operation: ControlOperation::Stop
            }))
            .await
            .is_error,
        Some(true),
        "control stop failed"
    );
    close_parity(fx).await;
}

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use std::fs::File;
use std::io::BufReader;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Notify;
use tokio::sync::mpsc::Sender;
use tokio::time;
use tracing::metadata::LevelFilter;
use tracing::{error, info, instrument};
use tracing_subscriber::{EnvFilter, FmtSubscriber};
use webrtc::api::APIBuilder;
use webrtc::api::interceptor_registry::register_default_interceptors;
use webrtc::api::media_engine::{MIME_TYPE_H264, MIME_TYPE_OPUS, MediaEngine};
use webrtc::ice_transport::ice_connection_state::RTCIceConnectionState;
use webrtc::ice_transport::ice_server::RTCIceServer;
use webrtc::interceptor::registry::Registry;
use webrtc::media::Sample;
use webrtc::media::io::h264_reader::H264Reader;
use webrtc::media::io::ogg_reader::OggReader;
use webrtc::peer_connection::configuration::RTCConfiguration;
use webrtc::peer_connection::peer_connection_state::RTCPeerConnectionState;
use webrtc::peer_connection::sdp::session_description::RTCSessionDescription;
use webrtc::rtp_transceiver::rtp_codec::RTCRtpCodecCapability;
use webrtc::rtp_transceiver::rtp_sender::RTCRtpSender;
use webrtc::track::track_local::TrackLocal;
use webrtc::track::track_local::track_local_static_sample::TrackLocalStaticSample;

mod result;
use result::Result;

#[tokio::main]
#[instrument(level = "info")]
async fn main() {
    let env_filter = EnvFilter::builder()
        .with_default_directive(LevelFilter::INFO.into())
        .from_env()
        .expect("Failed to parse env filter");

    let subscriber = FmtSubscriber::builder()
        .with_env_filter(env_filter)
        .finish();

    tracing::subscriber::set_global_default(subscriber).expect("Setting default subscriber failed");

    info!("Application started");

    if let Err(err) = run().await {
        error!("Application error: {:#}", err);
        std::process::exit(1);
    }

    info!("Application finished");
}

#[instrument(level = "info")]
async fn run() -> Result<()> {
    let mut engine = MediaEngine::default();
    engine.register_default_codecs()?;

    let mut registry = Registry::new();
    registry = register_default_interceptors(registry, &mut engine)?;

    let api = APIBuilder::new()
        .with_media_engine(engine)
        .with_interceptor_registry(registry)
        .build();

    let config = RTCConfiguration {
        ice_servers: vec![RTCIceServer {
            urls: vec!["stun:stun.l.google.com:19302".into()],
            ..Default::default()
        }],
        ..Default::default()
    };

    let peer_connection = api.new_peer_connection(config).await?;

    let notify_tx = Arc::new(Notify::new());
    let notify_video_tx = notify_tx.clone();
    let notify_audio_tx = notify_tx.clone();

    let (done_tx, mut done_rx) = tokio::sync::mpsc::channel::<()>(1);
    let video_done_tx = done_tx.clone();
    let audio_done_tx = done_tx.clone();

    let video_name = "output.h264";
    let audio_name = "output.ogg";

    // Video track
    let video_track = Arc::new(TrackLocalStaticSample::new(
        RTCRtpCodecCapability {
            mime_type: MIME_TYPE_H264.to_string(),
            ..Default::default()
        },
        "video".to_string(),
        "webrtc-rs".to_string(),
    ));

    let rtp_sender = peer_connection
        .add_track(Arc::clone(&video_track) as Arc<dyn TrackLocal + Send + Sync>)
        .await?;

    tokio::spawn(sink(rtp_sender));
    tokio::spawn(send_video(
        video_name,
        video_track,
        notify_video_tx,
        video_done_tx,
    ));

    // Audio track
    let audio_track = Arc::new(TrackLocalStaticSample::new(
        RTCRtpCodecCapability {
            mime_type: MIME_TYPE_OPUS.to_string(),
            ..Default::default()
        },
        "audio".to_string(),
        "webrtc-rs".to_string(),
    ));

    // Add track to PeerConnection
    let rtp_sender = peer_connection
        .add_track(Arc::clone(&audio_track) as Arc<dyn TrackLocal + Send + Sync>)
        .await?;

    tokio::spawn(sink(rtp_sender));
    tokio::spawn(send_audio(
        audio_name,
        audio_track,
        notify_audio_tx,
        audio_done_tx,
    ));

    peer_connection.on_ice_connection_state_change(Box::new(move |state| {
        info!("ICE connection state changed: {state}");
        if state == RTCIceConnectionState::Connected {
            notify_tx.notify_waiters();
        }
        Box::pin(async {})
    }));

    peer_connection.on_peer_connection_state_change(Box::new(move |state| {
        info!("Peer connection state changed: {state}");
        if state == RTCPeerConnectionState::Failed {
            info!("Connection failed, shutting down");
            let _ = done_tx.try_send(());
        }
        Box::pin(async {})
    }));

    // Wait for the offer to be pasted
    let line = must_read_stdin()?;
    let desc_data = String::from_utf8(BASE64_STANDARD.decode(line)?)?;
    let offer = serde_json::from_str::<RTCSessionDescription>(&desc_data)?;
    peer_connection.set_remote_description(offer).await?;

    let answer = peer_connection.create_answer(None).await?;
    let mut gather_complete = peer_connection.gathering_complete_promise().await;
    peer_connection.set_local_description(answer).await?;

    //  Block until ICE gathering is complete, disable trickle ICE
    let _ = gather_complete.recv().await;

    // Output the answer in base64 so we can paste it in the browser
    if let Some(local_desc) = peer_connection.local_description().await {
        let json_str = serde_json::to_string(&local_desc)?;
        let b64_str = BASE64_STANDARD.encode(&json_str.into_bytes());
        info!("{b64_str}");
    } else {
        error!("Failed to create session description");
    }

    info!("Press ctrl-c to stop");
    tokio::select! {
        _ = done_rx.recv() => {
            info!("Received done signal! Exiting...")
        }
        _ = tokio::signal::ctrl_c() => {
            info!("Received ctrl-c signal! Exiting...")
        }
    }
    peer_connection.close().await?;
    Ok(())
}

async fn sink(sender: Arc<RTCRtpSender>) -> Result<()> {
    let mut rtcp_buf = vec![0u8; 1536];
    while let Ok((_, _)) = sender.read(&mut rtcp_buf).await {}
    Ok(())
}

async fn send_video(
    filename: &str,
    track: Arc<TrackLocalStaticSample>,
    notify_start: Arc<Notify>,
    notify_done: Sender<()>,
) -> Result<()> {
    let file = File::open(filename)?;
    let reader = BufReader::new(file);
    let mut h264 = H264Reader::new(reader, 1_048_576);

    // Wait for the connection to be established
    notify_start.notified().await;

    info!("Play video file from disk {filename}");

    // 30 fps?
    let mut ticker = time::interval(Duration::from_millis(33));
    loop {
        let nal = match h264.next_nal() {
            Ok(nal) => nal,
            Err(err) => {
                info!("All video frames parsed and sent: {err}");
                break;
            }
        };
        track
            .write_sample(&Sample {
                data: nal.data.freeze(),
                duration: Duration::from_secs(1),
                ..Default::default()
            })
            .await?;
        let _ = ticker.tick().await;
    }
    let _ = notify_done.send(());
    Ok(())
}

async fn send_audio(
    filename: &str,
    track: Arc<TrackLocalStaticSample>,
    notify_start: Arc<Notify>,
    notify_done: Sender<()>,
) -> Result<()> {
    let file = File::open(filename)?;
    let reader = BufReader::new(file);
    let (mut ogg, _) = OggReader::new(reader, true)?;

    notify_start.notified().await;
    info!("Play audio file from disk {filename}");

    let mut ticker = time::interval(Duration::from_millis(200));
    let mut last_granule: u64 = 0;
    while let Ok((page_data, page_header)) = ogg.parse_next_page() {
        let sample_count = page_header.granule_position - last_granule;
        let sample_duration = Duration::from_micros(sample_count * 10_000 / 48_000);
        track
            .write_sample(&Sample {
                data: page_data.freeze(),
                duration: sample_duration,
                ..Default::default()
            })
            .await?;

        last_granule = page_header.granule_position;
        let _ = ticker.tick().await;
    }
    let _ = notify_done.send(());
    Ok(())
}

pub fn must_read_stdin() -> Result<String> {
    let mut line = String::new();

    std::io::stdin().read_line(&mut line)?;
    line = line.trim().to_owned();

    Ok(line)
}

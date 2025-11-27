use clap::{ArgGroup, Parser};
use tracing::level_filters::LevelFilter;
use tracing::{error, info, instrument};
use tracing_subscriber::{EnvFilter, FmtSubscriber};
use video::run;

#[derive(Parser, Debug)]
#[command(name = "video", about = "Video streaming application")]
#[clap(group(ArgGroup::new("input").required(true).args(&["video", "audio"]).multiple(true)))]
struct Args {
    #[arg(short = 'v', long = "video")]
    video: Option<String>,
    #[arg(short = 'a', long = "audio")]
    audio: Option<String>,
    #[arg(short = 'd', long = "debug")]
    debug: bool,
}

#[tokio::main]
#[instrument(level = "info")]
async fn main() {
    let args = Args::parse();
    let level = if args.debug { LevelFilter::DEBUG } else { LevelFilter::INFO };
    let env_filter = EnvFilter::builder()
        .with_default_directive(level.into())
        .from_env()
        .expect("Failed to parse env filter");

    let subscriber = FmtSubscriber::builder()
        .with_env_filter(env_filter)
        .finish();

    tracing::subscriber::set_global_default(subscriber).expect("Setting default subscriber failed");

    info!("Application started");

    if let Err(err) = run(args.video, args.audio).await {
        error!("Application error: {:#}", err);
        std::process::exit(1);
    }

    info!("Application finished");
}

mod apple;
mod audio;
mod bt;
mod buttons;
mod config;
mod deps;
mod equalizer;
mod http;
mod intent;
mod player;
mod playout;
mod preferences;
mod quasar;
mod raop;
mod station_airplay;
mod system;
mod voice;
mod volume;
mod wire;
use anyhow::{ensure, Result};
use clap::Parser;
use std::{path::PathBuf, sync::Arc};
#[derive(Parser)]
#[command(
    version,
    about = "Local Apple Music player for rooted Yandex Station / Luna"
)]
struct Args {
    #[arg(long, default_value = "/data/opt/applemusicair/private")]
    private: PathBuf,
    #[arg(long, default_value = "/tmp/applemusicair-cache")]
    cache: PathBuf,
    #[arg(long)]
    check: Option<String>,
    #[arg(long, conflicts_with_all = ["check", "browse", "install_deps"])]
    check_deps: bool,
    #[arg(long, conflicts_with_all = ["check", "browse", "check_deps"])]
    install_deps: bool,
    /// Resolve one catalog action and print the tracks: "radio:personal",
    /// "charts", "genre:rock", "for_you", "recent", "library_playlists"…
    #[arg(long, conflicts_with = "check")]
    browse: Option<String>,
    #[arg(long)]
    local_voice: bool,
    #[arg(long)]
    luna: bool,
}
// Two workers: the AirPlay output thread and the HTTP API must not stall each
// other while a phone streams.
/// Remove installer archives left in the small `/tmp` tmpfs. They are not
/// needed after Luna has unpacked the plugin and can fill the filesystem.
fn cleanup_installers() {
    let Ok(entries) = std::fs::read_dir("/tmp") else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("applemusicair-") && name.ends_with(".yap") {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() {
    if let Err(error) = run().await {
        eprintln!("player_exit: {}", error);
        std::process::exit(1);
    }
}
// Luna passes runtime credentials through the service environment.
fn luna_runtime(get: impl Fn(&str) -> Option<String>) -> Result<(String, String, &'static str)> {
    let (url, token, header) = match (get("LUNA_API_URL"), get("LUNA_API_TOKEN")) {
        (Some(url), Some(token)) => (url, token, "x-luna-token"),
        (None, None) => (
            get("YAM_API_URL").ok_or_else(|| anyhow::anyhow!("Missing Luna runtime URL"))?,
            get("YAM_API_TOKEN").ok_or_else(|| anyhow::anyhow!("Missing Luna runtime token"))?,
            "x-yam-token",
        ),
        _ => anyhow::bail!("Incomplete Luna runtime credentials"),
    };
    let parsed = reqwest::Url::parse(&url)?;
    ensure!(
        parsed.scheme() == "http"
            && parsed.host_str() == Some("127.0.0.1")
            && parsed.username().is_empty()
            && parsed.password().is_none(),
        "Luna runtime must be local"
    );
    ensure!(!token.is_empty(), "Empty Luna runtime token");
    Ok((url, token, header))
}
async fn run() -> Result<()> {
    let a = Args::parse();
    if a.check_deps || a.install_deps {
        let (ffmpeg, aplay) = config::Config::load(&a.private)
            .map(|config| (config.ffmpeg, config.aplay))
            .unwrap_or_else(|_| ("/opt/bin/ffmpeg".into(), "/usr/bin/aplay".into()));
        let report = deps::check(&ffmpeg, &aplay);
        print!("{}", report.text());
        if a.install_deps {
            let report = deps::install_missing(&report).await?;
            print!("{}", report.text());
            if !report.ok {
                anyhow::bail!("Required dependencies are still missing");
            }
        }
        return Ok(());
    }
    // The AirPlay library reports protocol problems through `tracing`; INFO is
    // too chatty (every RTSP keep-alive), warnings are what we need in the log.
    let _ = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::WARN)
        .with_writer(std::io::stderr)
        .try_init();
    // Luna grants exec to this trusted native plugin. Validate runtime identity before opening local IPC.
    if a.luna {
        let (url, token, header) = luna_runtime(|name| std::env::var(name).ok())?;
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(5))
            .build()?;
        // The service is started at boot before Luna finished binding its API:
        // retry instead of exiting, otherwise the plugin stays down until the
        // service is enabled by hand.
        let mut attempt = 0;
        loop {
            attempt += 1;
            match client
                .get(format!("{url}/device"))
                .header(header, token.clone())
                .send()
                .await
            {
                Ok(response) if response.status().is_success() => break,
                Ok(response) if attempt < 30 => {
                    eprintln!(
                        "luna_runtime_status={} attempt={attempt}",
                        response.status()
                    );
                }
                Ok(_) => {
                    return Err(anyhow::anyhow!("Luna runtime denied exec permission"));
                }
                Err(error) if attempt < 30 => {
                    eprintln!("luna_runtime_wait attempt={attempt}: {error}");
                }
                Err(_) => return Err(anyhow::anyhow!("Luna runtime unavailable")),
            }
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        }
    }
    let config = Arc::new(config::Config::load(&a.private)?);
    cleanup_installers();
    deps::ensure(&config.dependencies, &config.ffmpeg, &config.aplay).await?;
    // AirPlay latency is measured from the sink itself (`airplay_latency` in the
    // runtime log), never configured: see `playout` and `audio`.
    // Bind first so a duplicate instance cannot subscribe to voice or touch playback.
    let listener = if a.check.is_none() && a.browse.is_none() {
        Some(tokio::net::TcpListener::bind(("127.0.0.1", config.port)).await?)
    } else {
        None
    };
    let apple = apple::Apple::new(config.clone(), a.private.clone(), a.cache).await?;
    if let Some(spec) = a.browse {
        // "radio:personal", "genre:rock", or a bare action such as "charts".
        const ACTIONS: [&str; 16] = [
            "charts",
            "genre",
            "for_you",
            "recent",
            "library_playlists",
            "library_playlist",
            "library_albums",
            "library_artists",
            "artist_albums",
            "radio",
            "play",
            "auto",
            "artist",
            "album",
            "playlist",
            "library",
        ];
        let (action, query) = match spec.split_once(':') {
            Some((action, query)) => (action, query.trim()),
            None if ACTIONS.contains(&spec.as_str()) => (spec.as_str(), ""),
            None => ("auto", spec.as_str()),
        };
        let selection = apple.selection(action, query).await?;
        println!(
            "source={} name={} radio={} tracks={}",
            selection.source,
            selection.name.as_deref().unwrap_or(""),
            selection
                .radio
                .as_ref()
                .map(|station| station.id.as_str())
                .unwrap_or(""),
            selection.tracks.len()
        );
        for track in selection.tracks.iter().take(15) {
            println!("{} — {}", track.title, track.artist);
        }
        return Ok(());
    }
    if let Some(q) = a.check {
        let tracks = apple.select(&q, "play").await?;
        let t = tracks
            .tracks
            .first()
            .ok_or_else(|| anyhow::anyhow!("Nothing found"))?;
        let path = apple.prepare(t).await?;
        println!(
            "{} — {} ({} bytes)",
            t.title,
            t.artist,
            tokio::fs::metadata(path).await?.len()
        );
        return Ok(());
    }
    let volume = volume::Volume::start(config.native_volume_file.clone(), config.native_volume_max);
    let (player, rx) = player::Player::new(apple, volume, a.private.clone());
    let shared = player.shared.clone();
    let actor = tokio::spawn(player.run(rx));
    // Alarms, timers, calls and Alice's answers all play through Quasar's media
    // daemon; the queue and AirPlay yield to them.
    system::start(shared.clone());
    bt::start(shared.clone());
    buttons::start(shared.clone());
    if config.station_airplay() {
        station_airplay::start(shared.clone());
    } else if config.airplay_enabled {
        if let Err(error) = raop::start(shared.clone()).await {
            eprintln!("airplay_start_failed {error}");
        }
    } else {
        println!("airplay_disabled");
    }
    if a.local_voice {
        voice::start(shared.clone());
    }
    let shutdown_shared = shared.clone();
    let shutdown = async move {
        #[cfg(unix)]
        {
            let mut term =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                    .expect("SIGTERM");
            tokio::select! {_=tokio::signal::ctrl_c()=>{},_=term.recv()=>{}}
        }
        #[cfg(not(unix))]
        {
            let _ = tokio::signal::ctrl_c().await;
        }
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(4),
            shutdown_shared.command("local_shutdown", "", false),
        )
        .await;
    };
    println!(
        "ready port={} version={}",
        config.port,
        env!("CARGO_PKG_VERSION")
    );
    let result = axum::serve(listener.expect("service listener"), http::router(shared))
        .with_graceful_shutdown(shutdown)
        .await;
    actor.abort();
    result?;
    Ok(())
}

#[cfg(test)]
mod luna_runtime_tests {
    use super::*;
    fn read(values: &[(&str, &str)], key: &str) -> Option<String> {
        values
            .iter()
            .find(|(name, _)| *name == key)
            .map(|(_, value)| value.to_string())
    }
    #[test]
    fn legacy_runtime_environment_is_supported() {
        let values = [
            ("YAM_API_URL", "http://127.0.0.1:8098/api/runtime/test"),
            ("YAM_API_TOKEN", "fixture"),
        ];
        let (_, token, header) = luna_runtime(|key| read(&values, key)).unwrap();
        assert_eq!(header, "x-yam-token");
        assert_eq!(token, "fixture");
    }
    #[test]
    fn modern_runtime_uses_modern_header() {
        let values = [
            ("LUNA_API_URL", "http://127.0.0.1:8098/api/runtime/test"),
            ("LUNA_API_TOKEN", "fixture"),
        ];
        assert_eq!(
            luna_runtime(|key| read(&values, key)).unwrap().2,
            "x-luna-token"
        );
    }
    #[test]
    fn rejects_partial_or_external_runtime() {
        let partial = [
            ("LUNA_API_URL", "http://127.0.0.1:8098"),
            ("YAM_API_TOKEN", "fixture"),
        ];
        assert!(luna_runtime(|key| read(&partial, key)).is_err());
        let external = [
            ("YAM_API_URL", "http://127.0.0.1:8098@example.com"),
            ("YAM_API_TOKEN", "fixture"),
        ];
        assert!(luna_runtime(|key| read(&external, key)).is_err());
    }
}

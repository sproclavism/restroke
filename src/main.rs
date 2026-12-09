use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand};
use evdev::Device;

use restroke::config::{self, Config};
use restroke::devices::{self, Verdict};
use restroke::ipc::{self, Request};

/// Easystroke-style mouse gestures for Wayland: hold a mouse button, draw a
/// shape, release to run an action.
#[derive(Parser)]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Args)]
struct ConfigArg {
    /// Config file [default: ~/.config/restroke/config.toml]
    #[arg(long, short)]
    config: Option<PathBuf>,
}

impl ConfigArg {
    fn path(&self) -> PathBuf {
        self.config.clone().unwrap_or_else(config::default_path)
    }
}

#[derive(Subcommand)]
enum Command {
    /// Run the gesture daemon (grabs your mice).
    Run {
        #[command(flatten)]
        config: ConfigArg,
        /// Exit automatically after this many seconds (handy for testing).
        #[arg(long, value_name = "SECONDS")]
        exit_after: Option<u64>,
        /// Log every stroke with its best matches.
        #[arg(long, short)]
        verbose: bool,
    },
    /// Draw a gesture and save it. Without an action, adds another stroke
    /// variant to an existing gesture.
    Record {
        /// Gesture name
        name: String,
        /// Shell command to run
        #[arg(long, group = "action")]
        command: Option<String>,
        /// Key combination to press, e.g. "alt+left"
        #[arg(long, group = "action")]
        key: Option<String>,
        /// Mouse button to click, e.g. "middle"
        #[arg(long, group = "action")]
        button: Option<String>,
        /// Only in windows of this Hyprland class (see `hyprctl activewindow`)
        #[arg(long)]
        app: Option<String>,
        #[command(flatten)]
        config: ConfigArg,
    },
    /// List configured gestures.
    List {
        #[command(flatten)]
        config: ConfigArg,
    },
    /// Show input devices and which ones restroke would take over.
    Devices {
        #[command(flatten)]
        config: ConfigArg,
    },
    /// Make the running daemon reload its config.
    Reload,
    /// Show the running daemon's state.
    Status,
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(e) = real_main().await {
        eprintln!("restroke: {e:#}");
        std::process::exit(1);
    }
}

async fn real_main() -> Result<()> {
    match Cli::parse().command {
        Command::Run { config, exit_after, verbose } => {
            restroke::set_verbose(verbose);
            restroke::daemon::run(&config.path(), exit_after.map(Duration::from_secs)).await
        }
        Command::Record { name, command, key, button, app, config } => {
            record(&config.path(), &name, command, key, button, app).await
        }
        Command::List { config } => list(&config.path()),
        Command::Devices { config } => show_devices(&config.path()),
        Command::Reload => {
            let r = ipc::call(&Request::Reload, Duration::from_secs(5)).await?;
            println!("{}", r.message.unwrap_or_default());
            Ok(())
        }
        Command::Status => {
            let r = ipc::call(&Request::Status, Duration::from_secs(5)).await?;
            println!("{}", r.message.unwrap_or_default());
            Ok(())
        }
    }
}

async fn record(
    path: &std::path::Path,
    name: &str,
    command: Option<String>,
    key: Option<String>,
    button: Option<String>,
    app: Option<String>,
) -> Result<()> {
    // Validate before asking the user to draw anything.
    let action = match (command, key, button) {
        (Some(c), _, _) => Some(("command", c)),
        (_, Some(k), _) => {
            config::parse_key_combo(&k)?;
            Some(("key", k))
        }
        (_, _, Some(b)) => {
            config::parse_button(&b)?;
            Some(("button", b))
        }
        _ => None,
    };
    let cfg = Config::load_or_init(path)?;
    let exists = cfg
        .gestures
        .iter()
        .any(|g| g.name == name && g.app.as_deref() == app.as_deref());
    match (&action, exists) {
        (Some(_), true) => bail!(
            "gesture \"{name}\" already exists; run without an action to add another stroke to it"
        ),
        (None, false) => bail!("no gesture \"{name}\" yet; give --command, --key or --button"),
        _ => {}
    }

    println!(
        "Hold the gesture button ({:?}) and draw \"{name}\" now... (Ctrl-C to cancel)",
        cfg.tracker.button
    );
    let resp = ipc::call(&Request::Record, Duration::from_secs(120)).await?;
    let points = resp.points.context("daemon sent no stroke")?;

    for (other, score) in &resp.similar {
        if *score > cfg.min_score && other != name {
            println!(
                "warning: this also looks like \"{other}\" (score {score:.2}, threshold {:.2}); \
                 the better match wins at runtime",
                cfg.min_score
            );
        }
    }
    let created = config::add_stroke(
        path,
        name,
        action.as_ref().map(|(k, v)| (*k, v.as_str())),
        app.as_deref(),
        &points,
    )?;
    if created {
        println!("Saved new gesture \"{name}\" to {}", path.display());
    } else {
        println!("Added another stroke to \"{name}\"");
    }
    let r = ipc::call(&Request::Reload, Duration::from_secs(5)).await?;
    println!("{}", r.message.unwrap_or_default());
    Ok(())
}

fn list(path: &std::path::Path) -> Result<()> {
    let cfg = Config::load_or_init(path)?;
    println!("{} (gesture button {:?})", path.display(), cfg.tracker.button);
    for g in &cfg.gestures {
        let action = match &g.action {
            config::Action::Command(c) => format!("command: {c}"),
            config::Action::Key(k) => format!("key: {k:?}"),
            config::Action::Button(b) => format!("button: {b:?}"),
        };
        let app = g.app.as_deref().map(|a| format!(" [{a}]")).unwrap_or_default();
        println!("  {}{app}: {action} ({} stroke(s))", g.name, g.strokes.len());
    }
    Ok(())
}

fn show_devices(path: &std::path::Path) -> Result<()> {
    let cfg = Config::load_or_init(path)?;
    let mut denied = 0;
    let mut grab = 0;
    for node in devices::event_nodes() {
        match Device::open(&node) {
            Ok(dev) => {
                let verdict = devices::classify(&node, &dev, &cfg.devices);
                let what = match verdict {
                    Verdict::Grab => {
                        grab += 1;
                        "GRAB"
                    }
                    Verdict::NotAMouse => "-",
                    Verdict::Touchpad if cfg.touchpad.enabled => {
                        grab += 1;
                        "GRAB (touchpad)"
                    }
                    Verdict::Touchpad => "touchpad (off, see [touchpad])",
                    Verdict::Virtual => "virtual (skipped)",
                    Verdict::Filtered => "excluded by [devices]",
                };
                println!("{:<20} {:<45} {what}", node.display(), dev.name().unwrap_or("?"));
            }
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => denied += 1,
            Err(_) => {}
        }
    }
    if denied > 0 {
        println!("\n{denied} device(s) not readable (permission denied).");
        if cfg.touchpad.enabled {
            println!("Touchpads need contrib/71-restroke-touchpad.rules to be readable.");
        }
    }
    if grab == 0 {
        println!(
            "\nNo mice to take over. restroke needs read access to mice in /dev/input \
             and write access to /dev/uinput; see contrib/70-restroke.rules."
        );
    }
    if !std::fs::metadata("/dev/uinput").is_ok_and(|_| {
        std::fs::OpenOptions::new().write(true).open("/dev/uinput").is_ok()
    }) {
        println!("No write access to /dev/uinput.");
    }
    Ok(())
}

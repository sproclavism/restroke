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

#[derive(Args)]
#[group(multiple = false)]
struct ActionArgs {
    /// Shell command to run
    #[arg(long)]
    command: Option<String>,
    /// Key combination to press, e.g. "alt+left"
    #[arg(long)]
    key: Option<String>,
    /// Key combinations to press one after the other, e.g. "ctrl+l, f6"
    #[arg(long)]
    keys: Option<String>,
    /// Mouse button to click, e.g. "middle"
    #[arg(long)]
    button: Option<String>,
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
        #[command(flatten)]
        action: ActionArgs,
        /// Group or app the gesture belongs to. An unknown name creates an
        /// app for that window class (see `hyprctl activewindow`).
        #[arg(long = "in", value_name = "GROUP_OR_APP")]
        scope: Option<String>,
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
    /// Import gestures from easystroke (via tools/easystroke-export JSON).
    /// They are added to the config, after a backup of it.
    ImportEasystroke {
        /// Output of `easystroke-export`
        export: PathBuf,
        /// Only show what would be added
        #[arg(long)]
        dry_run: bool,
        #[command(flatten)]
        config: ConfigArg,
    },
    /// Show every stroke you draw with its best matches and scores. Actions
    /// are not run while this is active, unless --run-actions is given.
    Test {
        #[arg(long)]
        run_actions: bool,
    },
    /// Check the setup (permissions, devices, compositor, daemon) and explain
    /// how to fix problems.
    Doctor {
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
    let cli = Cli::parse();
    if !matches!(cli.command, Command::Run { .. }) {
        // Exit quietly when output goes to a closed pipe (`restroke list |
        // head`) instead of panicking. Not for the daemon: a client hanging
        // up must never kill it.
        // SAFETY: setting a signal disposition before any threads use it.
        unsafe {
            libc::signal(libc::SIGPIPE, libc::SIG_DFL);
        }
    }
    match cli.command {
        Command::Run {
            config,
            exit_after,
            verbose,
        } => {
            restroke::set_verbose(verbose);
            restroke::daemon::run(&config.path(), exit_after.map(Duration::from_secs)).await
        }
        Command::Record {
            name,
            action,
            scope,
            config,
        } => record(&config.path(), &name, action, scope).await,
        Command::List { config } => list(&config.path()),
        Command::Devices { config } => show_devices(&config.path()),
        Command::ImportEasystroke {
            export,
            dry_run,
            config,
        } => {
            // Only the default config is the one a running daemon uses.
            let reload = config.config.is_none();
            import(&export, dry_run, &config.path(), reload).await
        }
        Command::Test { run_actions } => test(run_actions).await,
        Command::Doctor { config } => {
            if restroke::doctor::run(&config.path()).await {
                Ok(())
            } else {
                std::process::exit(1);
            }
        }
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

async fn record(path: &std::path::Path, name: &str, action: ActionArgs, scope: Option<String>) -> Result<()> {
    // Validate before asking the user to draw anything.
    let action: Option<(&str, toml_edit::Value)> = match action {
        ActionArgs { command: Some(c), .. } => Some(("command", c.into())),
        ActionArgs { key: Some(k), .. } => {
            config::parse_key_combo(&k)?;
            Some(("key", k.into()))
        }
        ActionArgs { keys: Some(ks), .. } => {
            let mut arr = toml_edit::Array::new();
            for k in ks.split(',').map(str::trim) {
                config::parse_key_combo(k)?;
                arr.push(k);
            }
            Some(("keys", arr.into()))
        }
        ActionArgs { button: Some(b), .. } => {
            config::parse_button(&b)?;
            Some(("button", b.into()))
        }
        _ => None,
    };
    let cfg = Config::load_or_init(path)?;
    let scope_id = scope.as_deref().and_then(|s| cfg.scopes.find(s));
    let exists = cfg.gestures.iter().any(|g| g.name == name && g.scope == scope_id);
    match (&action, exists) {
        (Some(_), true) => {
            bail!("gesture \"{name}\" already exists; run without an action to add another stroke to it")
        }
        (None, false) => bail!("no gesture \"{name}\" yet; give --command, --key, --keys or --button"),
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
    let added = config::add_stroke(path, name, action, scope.as_deref(), &points)?;
    if added.new_app {
        let s = scope.as_deref().unwrap_or_default();
        println!("Created [[app]] \"{s}\" for windows of class \"{s}\" (edit its `match` if needed)");
    }
    if added.new_gesture {
        println!("Saved new gesture \"{name}\" to {}", path.display());
    } else {
        println!("Added another stroke to \"{name}\"");
    }
    let r = ipc::call(&Request::Reload, Duration::from_secs(5)).await?;
    println!("{}", r.message.unwrap_or_default());
    Ok(())
}

async fn import(export: &std::path::Path, dry_run: bool, path: &std::path::Path, reload: bool) -> Result<()> {
    let json = std::fs::read_to_string(export).with_context(|| format!("reading {}", export.display()))?;
    Config::load_or_init(path)?; // creates the default config if needed
    let summary = if dry_run {
        let existing = std::fs::read_to_string(path)?;
        let (toml, summary) = restroke::import::preview(&json, &existing)?;
        println!("{toml}");
        summary
    } else {
        let stamp = restroke::import::timestamp();
        let (backup, summary) = restroke::import::import_into(&json, path, &stamp)?;
        println!("Backup of the previous config: {}", backup.display());
        println!("Imported into {}", path.display());
        summary
    };
    eprintln!(
        "{} group(s), {} app(s), {} gesture(s), {} override(s); {} gesture(s) imported disabled",
        summary.groups, summary.apps, summary.gestures, summary.overrides, summary.disabled
    );
    for n in &summary.notes {
        eprintln!("note: {n}");
    }
    if !dry_run && reload {
        match ipc::call(&Request::Reload, Duration::from_secs(5)).await {
            Ok(r) => println!("{}", r.message.unwrap_or_default()),
            Err(_) => println!("(restroke isn't running; the import is used the next time it starts)"),
        }
    }
    Ok(())
}

async fn test(run_actions: bool) -> Result<()> {
    use tokio::io::AsyncBufReadExt;

    let (mut reader, _keep_open) = ipc::watch(!run_actions).await?;
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line).await? == 0 {
            bail!("the daemon stopped");
        }
        let resp: ipc::Response = serde_json::from_str(&line).context("bad message from daemon")?;
        if let Some(e) = resp.error {
            bail!(e);
        }
        if let Some(m) = resp.message {
            println!("{m}. Draw gestures; Ctrl-C to stop.\n");
        }
        if let Some(r) = resp.report {
            print_report(&r);
        }
    }
}

fn print_report(r: &ipc::StrokeReport) {
    let mut title: String = r.window_title.chars().take(60).collect();
    if r.window_title.chars().count() > 60 {
        title.push('…');
    }
    let window = if r.window_class.is_empty() {
        "(no window info)".to_string()
    } else {
        r.window_class.clone()
    };
    println!("{window} \"{title}\"  →  {}", r.applies);
    match r.note.as_str() {
        "cancelled" => println!("  cancelled (another button was pressed while drawing)"),
        "too short" => println!("  too short to be a gesture"),
        "recorded" => println!("  recorded by `restroke record`"),
        _ => {
            for (i, c) in r.candidates.iter().enumerate() {
                let mark = if i == 0 && r.matched.as_deref() == Some(c.name.as_str()) {
                    "✔"
                } else {
                    " "
                };
                println!("  {mark} {:.2}  {}  [{}]  {}", c.score, c.name, c.place, c.action);
            }
            match &r.matched {
                None if r.candidates.is_empty() => println!("  no gestures apply here"),
                None => println!("  no match (needs a score above {:.2})", r.min_score),
                Some(_) if !r.ran => println!("  (not run: test mode)"),
                Some(_) => {}
            }
        }
    }
    println!();
}

fn list(path: &std::path::Path) -> Result<()> {
    use restroke::scopes::{ScopeId, ScopeKind};

    let cfg = Config::load_or_init(path)?;
    println!("{} (gesture button {:?})", path.display(), cfg.tracker.button);

    let gesture_line = |g: &config::Gesture, indent: &str| {
        let action = g
            .action
            .as_ref()
            .map_or("(no action)".to_string(), |a| a.describe());
        let off = if g.enabled { "" } else { "  [disabled]" };
        println!(
            "{indent}  {}: {action} ({} stroke(s)){off}",
            g.name,
            g.strokes.len()
        );
        for (sid, ov) in &g.overrides {
            let what = ov.as_ref().map_or("off".to_string(), |a| a.describe());
            println!("{indent}      in {}: {what}", cfg.scopes.name(*sid));
        }
    };
    fn walk(
        cfg: &Config,
        parent: Option<ScopeId>,
        depth: usize,
        gesture_line: &dyn Fn(&config::Gesture, &str),
    ) {
        for (id, s) in cfg.scopes.iter().filter(|(_, s)| s.parent == parent) {
            let indent = "  ".repeat(depth);
            let kind = match &s.kind {
                ScopeKind::Group => "group",
                ScopeKind::App(_) => "app",
            };
            let mut notes = Vec::new();
            if s.gestures == Some(false) {
                notes.push("gestures off".to_string());
            }
            if let Some(b) = s.gesture_button {
                notes.push(format!("button {b:?}"));
            }
            let notes = if notes.is_empty() {
                String::new()
            } else {
                format!(" ({})", notes.join(", "))
            };
            println!("{indent}{kind} {}{notes}", s.name);
            for g in cfg.gestures.iter().filter(|g| g.scope == Some(id)) {
                gesture_line(g, &indent);
            }
            walk(cfg, Some(id), depth + 1, gesture_line);
        }
    }
    println!("global");
    for g in cfg.gestures.iter().filter(|g| g.scope.is_none()) {
        gesture_line(g, "");
    }
    walk(&cfg, None, 0, &gesture_line);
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
        std::fs::OpenOptions::new()
            .write(true)
            .open("/dev/uinput")
            .is_ok()
    }) {
        println!("No write access to /dev/uinput.");
    }
    Ok(())
}

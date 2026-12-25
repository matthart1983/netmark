use anyhow::{bail, Result};
use clap::{Args, CommandFactory, Parser, Subcommand};
use netmark::host::LinkKind;
use netmark::net::live::Feed;
use netmark::net::server::Log;
use netmark::net::DEFAULT_PORT;
use netmark::session::{self, Listen, Options};
use netmark::tui::{FormDefaults, Start};
use netmark::{report, tui};
use std::io::{IsTerminal, Write};
use std::net::IpAddr;
use std::time::Duration;

#[derive(Parser)]
#[command(
    version,
    about = "Network speed and delay between two of your own machines. Nothing is uploaded.",
    after_help = "Run netmark on both machines, then type what one shows into the other.\nIn a terminal without the full screen, run `netmark serve` on one machine and\nthe command it shows on the other."
)]
struct Cli {
    #[command(subcommand)]
    action: Option<Action>,
    #[command(flatten)]
    run: Run,
    /// Print plain text instead of the full-screen view
    #[arg(long, global = true)]
    plain: bool,
    /// Colours of the full-screen view. By default, dark, or terminal where
    /// the terminal does not say it can show 24-bit colour
    #[arg(long, global = true, value_enum, env = "NETMARK_THEME")]
    theme: Option<tui::ThemeName>,
}

#[derive(Subcommand)]
enum Action {
    /// Wait for the other machine to connect
    Serve {
        #[arg(long, default_value_t = DEFAULT_PORT)]
        port: u16,
        /// Listen on this address only
        #[arg(long)]
        bind: Option<IpAddr>,
        /// Also accept clients from the internet
        #[arg(long)]
        allow_public: bool,
    },
    /// Check how much this machine can push through itself. Not a network speed.
    SelfCheck {
        /// Print the result as JSON
        #[arg(long)]
        json: bool,
    },
}

#[derive(Args)]
struct Run {
    /// The machine running `netmark serve`
    host: Option<String>,
    /// The code it printed
    #[arg(long, requires = "host")]
    code: Option<String>,
    #[arg(long, default_value_t = DEFAULT_PORT)]
    port: u16,
    /// 3 rounds instead of 5, about a minute
    #[arg(long, conflicts_with = "careful")]
    quick: bool,
    /// 10 rounds, over 3 minutes
    #[arg(long)]
    careful: bool,
    /// One connection instead of four
    #[arg(long)]
    single: bool,
    /// Print the result as JSON
    #[arg(long)]
    json: bool,
    /// Do not write a result file in this folder
    #[arg(long)]
    no_save: bool,
}

impl Run {
    fn any(&self) -> bool {
        self.host.is_some()
            || self.port != DEFAULT_PORT
            || self.quick
            || self.careful
            || self.single
            || self.json
            || self.no_save
    }
}

fn main() {
    let cli = Cli::parse();
    // The full screen is for a person at a terminal. Pipes and scripts get text.
    let screen = (!cli.plain
        && std::io::stdin().is_terminal()
        && std::io::stdout().is_terminal()
        && std::env::var_os("TERM").is_some_and(|t| t != "dumb"))
    .then(|| tui::Theme::pick(cli.theme));
    let result = refuse_debug_build().and_then(|()| run(cli.action, cli.run, screen));
    if let Err(e) = result {
        eprintln!("netmark: {e:#}");
        std::process::exit(1);
    }
}

fn run(action: Option<Action>, run: Run, screen: Option<tui::Theme>) -> Result<()> {
    let bare = std::env::args_os().len() == 1;
    // clap could refuse this itself, but then `netmark --plain serve` fails too.
    if action.is_some() && run.any() {
        Cli::command()
            .error(
                clap::error::ErrorKind::ArgumentConflict,
                "an address and test options don't go with a command. Put the command's own options after it, such as:\n  netmark serve --port 9000",
            )
            .exit();
    }
    let defaults = FormDefaults {
        length: match (run.quick, run.careful) {
            (true, _) => 0,
            (_, true) => 2,
            _ => 1,
        },
        single: run.single,
        save: !run.no_save,
    };
    let json = run.json;
    let show = |start, theme| tui::run(start, defaults, theme);
    match (action, screen) {
        (
            Some(Action::Serve {
                port,
                bind,
                allow_public,
            }),
            screen,
        ) => {
            let listen = Listen {
                port,
                bind,
                allow_public,
            };
            match screen {
                Some(theme) => show(Start::Serve(listen), theme),
                None => serve(listen),
            }
        }
        (Some(Action::SelfCheck { json: false }), Some(theme)) => show(Start::SelfCheck, theme),
        (Some(Action::SelfCheck { json }), _) => self_check(json),
        (None, screen) => match (run.host, run.code, screen) {
            (Some(host), Some(code), screen) => {
                let options = Options {
                    host,
                    port: run.port,
                    code,
                    quick: run.quick,
                    careful: run.careful,
                    single: run.single,
                    save: !run.no_save,
                };
                match screen {
                    Some(theme) if !json => show(Start::Net(options), theme),
                    _ => net(&options, json),
                }
            }
            (None, None, Some(theme)) if !json => {
                let port = run.port;
                show(Start::Open { host: None, port }, theme)
            }
            (Some(host), None, Some(theme)) if !json => {
                let (host, port) = (Some(host), run.port);
                show(Start::Open { host, port }, theme)
            }
            _ if bare => {
                Cli::command().print_help()?;
                std::process::exit(2);
            }
            _ => Cli::command()
                .error(
                    clap::error::ErrorKind::MissingRequiredArgument,
                    "need the other machine's address and the code it shows, such as:\n  netmark 192.168.1.20 --code 4821-7730",
                )
                .exit(),
        },
    }
}

fn refuse_debug_build() -> Result<()> {
    if cfg!(debug_assertions) && std::env::var_os("NETMARK_ALLOW_DEBUG").is_none() {
        bail!("this is a debug build, so its numbers mean nothing. Build with --release.");
    }
    Ok(())
}

fn serve(listen: Listen) -> Result<()> {
    let (server, addrs) = session::listen(listen, Log::Print)?;
    let port_arg = session::port_arg(&server);
    println!("On the other machine, run:\n");
    if addrs.is_empty() {
        println!(
            "  netmark <this machine's address>{port_arg} --code {}",
            server.code()
        );
    }
    for (i, (ip, kind)) in addrs.iter().enumerate() {
        let note = match kind {
            LinkKind::Wifi => "   (over Wi-Fi)",
            LinkKind::Vpn => "   (over a VPN)",
            _ => "",
        };
        let or = if i > 0 { "or " } else { "" };
        println!(
            "  {or}netmark {ip}{port_arg} --code {}{note}",
            server.code()
        );
    }
    println!(
        "\nIf it cannot connect, allow port {} (TCP and UDP) in this machine's firewall.",
        server.port()
    );
    println!("The traffic is filler and is not encrypted. Ctrl-C stops; so do 10 idle minutes.\n");
    server.run()?;
    println!("Nobody connected for 10 minutes, so this server has stopped.");
    Ok(())
}

fn progress(rounds: u32) -> impl FnMut(u32, &str) {
    let live = std::io::stderr().is_terminal();
    move |n, step| {
        if live {
            eprint!("\r\x1b[KRound {n} of {rounds}: {step}");
            let _ = std::io::stderr().flush();
        }
    }
}

fn clear_progress() {
    if std::io::stderr().is_terminal() {
        eprint!("\r\x1b[K");
    }
}

fn net(options: &Options, json: bool) -> Result<()> {
    let (mut client, setup) = session::connect(options)?;
    let notes = session::notes(&setup);
    let (plan, public) = (setup.plan, setup.public);
    let rate = setup.link_mbps();
    let data = plan.bytes_at(f64::from(rate.unwrap_or(1000))) / 1e9;
    eprintln!(
        "About {} s. {} {data:.1} GB{}.",
        plan.length().as_secs(),
        if rate.is_some() {
            "Moves up to"
        } else {
            "Moves about"
        },
        if rate.is_some() {
            ""
        } else {
            " for each 1 Gbit/s of speed"
        }
    );
    if public {
        eprintln!("This crosses the internet and may count against a data limit. Ctrl-C to stop.");
        std::thread::sleep(Duration::from_secs(3));
    }
    eprintln!("Watch it live in another terminal: netwatch\n");

    let started = jiff::ZonedDateTime::now();
    let rounds = client.run(&plan, progress(plan.rounds));
    clear_progress();
    let report = session::report(setup, options.single, &started, &rounds?, notes)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print!("{}", report.text());
    }
    if options.save {
        let (path, saved) = session::save(&report, &started);
        match saved {
            Ok(()) => eprintln!("\nSaved: {}", path.display()),
            Err(e) => eprintln!("\nCould not save {}: {e}", path.display()),
        }
    }
    Ok(())
}

fn self_check(json: bool) -> Result<()> {
    let result = session::self_check(Feed::default(), progress(session::self_check_plan().rounds));
    clear_progress();
    let r = result?;
    if json {
        println!("{}", serde_json::to_string_pretty(&r)?);
    } else {
        print!("{}", report::self_check_text(&r));
    }
    Ok(())
}

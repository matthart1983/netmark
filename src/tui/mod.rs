//! The full-screen view. It draws at most 4 times a second during a test, and
//! otherwise only when something changed.

mod copy;
mod draw;
#[cfg(test)]
mod fixture;
mod live;
mod pages;
mod result;
mod start;
#[cfg(test)]
mod tests;
mod theme;

pub use start::FormDefaults;
pub use theme::{Theme, ThemeName};

use crate::host::LinkKind;
use crate::net::live::{self as readings, Feed, Problem, Reading};
use crate::net::proto::{code_digits, Direction, WRONG_CODE};
use crate::net::server::{Log, News};
use crate::net::DEFAULT_PORT;
use crate::report::{self, Report};
use crate::session::{self, Listen, Options, Setup};
use anyhow::Result;
use draw::{Pen, Shown, Size};
use jiff::ZonedDateTime;
use pages::Message;
use ratatui::crossterm::event::{
    self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEvent, KeyEventKind,
    KeyModifiers,
};
use ratatui::crossterm::execute;
use result::{Finished, Past};
use start::{Choice, Entry, Showing};
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Time between redraws during a test.
const FRAME: Duration = Duration::from_millis(250);
/// How often a still screen looks for news.
const LOOK: Duration = Duration::from_millis(100);
/// The other machine hangs up on a client that is silent for 30 s.
const STALE: Duration = Duration::from_secs(20);

enum Next {
    Stay,
    Redraw,
    /// To where this was opened from.
    Back,
    Quit,
}

trait Screen {
    fn draw(&mut self, p: &mut Pen);
    /// Takes in what happened since the last call.
    fn news(&mut self) -> Next;
    fn key(&mut self, k: KeyEvent) -> Next;
    fn paste(&mut self, _: &str) {}
    /// True while the picture moves by itself.
    fn moving(&self) -> bool;
}

/// Runs a screen until it is done. True if it was interrupted.
fn show(screen: &mut impl Screen, theme: Theme) -> Result<bool> {
    let mut terminal = ratatui::try_init()?;
    let _ = execute!(std::io::stdout(), EnableBracketedPaste);
    let ended = (|| -> Result<bool> {
        let mut dirty = true;
        loop {
            match screen.news() {
                Next::Stay => {}
                Next::Redraw | Next::Back => dirty = true,
                Next::Quit => return Ok(false),
            }
            if dirty || screen.moving() {
                terminal.draw(|f| screen.draw(&mut Pen::new(f.buffer_mut(), theme)))?;
                dirty = false;
            }
            if !event::poll(if screen.moving() { FRAME } else { LOOK })? {
                continue;
            }
            match event::read()? {
                Event::Key(k) if k.kind != KeyEventKind::Release => {
                    let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
                    if ctrl && k.code == KeyCode::Char('c') {
                        return Ok(true);
                    }
                    match screen.key(k) {
                        // Every key but this one is worth a redraw.
                        Next::Quit => return Ok(false),
                        _ => dirty = true,
                    }
                }
                Event::Paste(text) => {
                    screen.paste(&text);
                    dirty = true;
                }
                Event::Resize(..) => dirty = true,
                _ => {}
            }
        }
    })();
    let _ = execute!(std::io::stdout(), DisableBracketedPaste);
    let restored = ratatui::try_restore();
    let interrupted = ended?;
    restored?;
    Ok(interrupted)
}

fn stamp(t: &ZonedDateTime) -> String {
    t.strftime("%-d %b %Y %H:%M").to_string()
}

// ---------- the whole program ----------

/// Where to begin.
pub enum Start {
    /// The opening screen, with an address already typed if there is one.
    Open {
        host: Option<String>,
        port: u16,
    },
    /// The same, listening as the person asked.
    Serve(Listen),
    Net(Options),
    SelfCheck,
}

struct App {
    open: Open,
    /// The test on this machine, over the opening screen.
    net: Option<Box<Net>>,
    help: bool,
    last: Option<Printed>,
}

/// Shows the program until the person leaves it. What a pipe would have got
/// then stays in the terminal.
pub fn run(start: Start, defaults: FormDefaults, theme: Theme) -> Result<()> {
    let mut open = Open::new(&defaults);
    let mut net = None;
    match start {
        Start::Open { host, port } => {
            if let Some(host) = host {
                open.entry.typed = start::address(&host, port) + " ";
            }
            open.listen();
        }
        Start::Serve(l) => {
            open.how = l;
            // Asked for by name, so a port in use ends it as it does in a pipe.
            let serve = Serve::new(l)?;
            open.take(Ok(serve));
        }
        Start::Net(o) => net = Some(Box::new(Net::new(Work::Test(o)))),
        Start::SelfCheck => net = Some(Box::new(Net::new(Work::SelfCheck))),
    }
    let mut app = App {
        open,
        net,
        help: false,
        last: None,
    };
    let stopped = show(&mut app, theme)?;
    app.keep_result();
    if let Some(l) = &app.last {
        print!("{}", l.text);
        match &l.saved {
            Some(Ok(name)) => eprintln!("\nSaved: {name}"),
            Some(Err(())) => eprintln!("\nCould not save the result in this folder."),
            None => {}
        }
    }
    match app.net.as_ref().map(|n| &n.page) {
        Some(Page::Live(_)) => {
            eprintln!("netmark: stopped. A stopped test has no result.");
            std::process::exit(if stopped { 130 } else { 1 });
        }
        Some(Page::Message(m)) => {
            eprintln!("netmark: {}", m.detail);
            std::process::exit(1);
        }
        _ => {}
    }
    if stopped {
        std::process::exit(130);
    }
    Ok(())
}

impl App {
    fn keep_result(&mut self) {
        if let Some(n) = &mut self.net {
            self.last = n.last.take().or(self.last.take());
        }
    }

    fn back(&mut self) {
        self.keep_result();
        if let Some(Work::Test(o)) = self.net.take().map(|n| n.work) {
            let digits = draw::code(&code_digits(&o.code));
            self.open.entry.typed = format!("{} {digits}", start::address(&o.host, o.port));
        }
        self.open.listen();
    }

    /// Nothing may connect to this machine while it runs a test of its own.
    fn test(&mut self, work: Work) {
        self.open.serve = Err(String::new());
        self.net = Some(Box::new(Net::new(work)));
    }

    fn then(&mut self, n: Next) -> Next {
        if matches!(n, Next::Back) {
            self.back();
            return Next::Redraw;
        }
        n
    }
}

impl Screen for App {
    fn moving(&self) -> bool {
        self.net.as_ref().is_some_and(|n| n.moving())
    }

    fn news(&mut self) -> Next {
        match &mut self.net {
            Some(n) => {
                let next = n.news();
                self.then(next)
            }
            None => self.open.news(),
        }
    }

    fn draw(&mut self, p: &mut Pen) {
        match &mut self.net {
            Some(n) => n.draw(p),
            None if self.help && p.size() != Size::TooSmall => pages::help(p),
            None => self.open.draw(p),
        }
    }

    fn key(&mut self, k: KeyEvent) -> Next {
        if let Some(n) = &mut self.net {
            let next = n.key(k);
            return self.then(next);
        }
        if self.help {
            match k.code {
                KeyCode::Char('q') if !self.open.busy() => return Next::Quit,
                KeyCode::Char('q' | '?') | KeyCode::Esc => self.help = false,
                _ => {}
            }
            return Next::Redraw;
        }
        // No address has a question mark in it.
        if k.code == KeyCode::Char('?') {
            self.help = true;
            return Next::Redraw;
        }
        match self.open.key(k) {
            Do::Nothing => Next::Redraw,
            Do::Quit => Next::Quit,
            Do::Start(work) => {
                self.test(work);
                Next::Redraw
            }
        }
    }

    fn paste(&mut self, text: &str) {
        match &mut self.net {
            Some(n) => n.paste(text),
            None if !self.help && !self.open.busy() => {
                self.open.chosen = Choice::Test;
                self.open.entry.paste(text);
            }
            None => {}
        }
    }
}

// ---------- the opening screen ----------

/// What a key on the opening screen leads to.
enum Do {
    Nothing,
    Quit,
    Start(Work),
}

/// This machine waits for the other one here, and can start a test itself.
struct Open {
    entry: Entry,
    chosen: Choice,
    how: Listen,
    /// Waiting for the other machine, or why not.
    serve: Result<Serve, String>,
    copied: Option<&'static str>,
}

impl Open {
    fn new(defaults: &FormDefaults) -> Self {
        Self {
            entry: Entry::new(String::new(), defaults),
            chosen: Choice::Test,
            how: Listen {
                port: DEFAULT_PORT,
                bind: None,
                allow_public: false,
            },
            serve: Err(String::new()),
            copied: None,
        }
    }

    fn listen(&mut self) {
        // The old one has to let go of the port first.
        self.serve = Err(String::new());
        self.copied = None;
        let serve = Serve::new(self.how);
        self.take(serve);
    }

    fn take(&mut self, serve: Result<Serve>) {
        self.serve = match serve {
            Ok(s) if s.showing.addrs.is_empty() => {
                Err("This machine has no private network address.".into())
            }
            Ok(s) => Ok(s),
            Err(e) => {
                let mut says = format!("Not listening: {e:#}.");
                if says.contains("in use") {
                    says = format!(
                        "Not listening: port {} is in use, perhaps by another netmark.",
                        self.how.port
                    );
                }
                Err(says)
            }
        };
        if self.serve.is_ok() && self.chosen == Choice::Listen {
            self.chosen = Choice::Test;
        }
    }

    /// The other machine is testing with this one.
    fn busy(&self) -> bool {
        self.serve.as_ref().is_ok_and(|s| s.client.is_some())
    }

    fn choices(&self) -> &'static [Choice] {
        if self.serve.is_ok() {
            &[Choice::Test, Choice::Alone]
        } else {
            &[Choice::Test, Choice::Alone, Choice::Listen]
        }
    }

    fn news(&mut self) -> Next {
        let Ok(s) = &mut self.serve else {
            return Next::Stay;
        };
        if let Ok(end) = s.ended.try_recv() {
            self.serve = Err(match end {
                Ok(()) => "Not listening: nobody connected for 10 minutes.".into(),
                Err(e) => format!("Not listening: {e:#}."),
            });
            return Next::Redraw;
        }
        s.news()
    }

    fn draw(&mut self, p: &mut Pen) {
        let client = self.serve.as_ref().ok().and_then(|s| s.client);
        if p.size() == Size::TooSmall {
            let running = client.map(|_| "A test is running.");
            return pages::too_small(p, "ready", running);
        }
        if let (Ok(s), Some(peer)) = (&self.serve, client) {
            pages::serving(p, peer, s.now, s.last);
            if s.asking {
                pages::quit_box(p, true);
            }
            return;
        }
        let view = start::View {
            showing: self
                .serve
                .as_ref()
                .map(|s| &s.showing)
                .map_err(String::as_str),
            entry: &self.entry,
            chosen: self.chosen,
            choices: self.choices(),
            copied: self.copied,
        };
        start::draw(p, &view);
    }

    fn key(&mut self, k: KeyEvent) -> Do {
        if let Some(s) = self.serve.as_mut().ok().filter(|s| s.client.is_some()) {
            return s.key(k);
        }
        let choices = self.choices();
        let at = choices.iter().position(|c| *c == self.chosen).unwrap_or(0);
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        self.copied = None;
        match k.code {
            KeyCode::Esc => return Do::Quit,
            KeyCode::Up => self.chosen = choices[(at + choices.len() - 1) % choices.len()],
            KeyCode::Down => self.chosen = choices[(at + 1) % choices.len()],
            KeyCode::Tab => self.entry.length = (self.entry.length + 1) % 3,
            KeyCode::BackTab => self.entry.length = (self.entry.length + 2) % 3,
            KeyCode::Char('y') if ctrl => {
                if let Ok(s) = &self.serve {
                    self.copied = copy::copy(&s.showing.command()).map(|c| match c {
                        "copied as text" => "copied the command",
                        other => other,
                    });
                }
            }
            KeyCode::Enter => match self.chosen {
                Choice::Alone => return Do::Start(Work::SelfCheck),
                Choice::Listen => self.listen(),
                Choice::Test => {
                    if let Some(o) = self.entry.start() {
                        return Do::Start(Work::Test(o));
                    }
                }
            },
            // Whatever is chosen, typing goes to the only line there is.
            _ => {
                if self.entry.key(k) {
                    self.chosen = Choice::Test;
                }
            }
        }
        Do::Nothing
    }
}

// ---------- the test ----------

/// What the test's thread reports.
enum Job {
    Ready(Box<Setup>),
    Started(Box<Setup>),
    Finished(Box<Report>, ZonedDateTime),
    Failed(anyhow::Error),
}

/// Dropping this leaves the thread to end by itself. It holds nothing open
/// once the test is over.
struct Running {
    jobs: Receiver<Job>,
    readings: Receiver<Reading>,
    start: Sender<()>,
}

/// What a run measures.
#[derive(Clone)]
enum Work {
    Test(Options),
    SelfCheck,
}

fn launch(work: Work) -> Running {
    let (job, jobs) = mpsc::channel();
    let (feed, readings) = mpsc::channel();
    let (start, go) = mpsc::channel();
    std::thread::spawn(move || {
        let ended = match work {
            Work::Test(o) => test(&o, &job, feed, &go),
            Work::SelfCheck => self_check(&job, feed),
        };
        if let Err(e) = ended {
            let _ = job.send(Job::Failed(e));
        }
    });
    Running {
        jobs,
        readings,
        start,
    }
}

/// Connects, giving our own last session a moment to be cleared away.
fn connect(o: &Options) -> Result<(crate::net::client::Client, Setup)> {
    let mut tries = 0;
    loop {
        match session::connect(o) {
            Err(e) if tries < 5 && readings::problem(&e, false) == Some(Problem::Busy) => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(200));
            }
            other => return other,
        }
    }
}

fn test(o: &Options, job: &Sender<Job>, feed: Sender<Reading>, go: &Receiver<()>) -> Result<()> {
    let (mut client, setup) = connect(o)?;
    let connected = Instant::now();
    let _ = job.send(Job::Ready(Box::new(setup.clone())));
    let notes = session::notes(&setup);
    if go.recv().is_err() {
        return Ok(());
    }
    if connected.elapsed() > STALE {
        drop(client);
        client = connect(o)?.0;
    }
    client.feed = Feed(Some(feed));
    // The person may have left while the start signal was on its way.
    if job.send(Job::Started(Box::new(setup.clone()))).is_err() {
        return Ok(());
    }
    let started = ZonedDateTime::now();
    let rounds = client.run(&setup.plan, |_, _| {})?;
    // Lets the other machine serve someone else while the result is read.
    drop(client);
    let report = session::report(setup, o.single, &started, &rounds, notes)?;
    let _ = job.send(Job::Finished(Box::new(report), started));
    Ok(())
}

fn self_check(job: &Sender<Job>, feed: Sender<Reading>) -> Result<()> {
    let started = ZonedDateTime::now();
    let _ = job.send(Job::Started(Box::new(session::self_check_setup())));
    let report = session::self_check(Feed(Some(feed)), |_, _| {})?;
    let _ = job.send(Job::Finished(Box::new(report), started));
    Ok(())
}

enum Page {
    Connecting,
    /// Only for traffic that leaves the local network.
    Ask(Box<Setup>),
    Live(Box<live::Live>),
    Result(Box<Finished>),
    Message(Message),
}

struct Net {
    work: Work,
    /// The latest result, for the terminal once the screen is gone.
    last: Option<Printed>,
    page: Page,
    running: Running,
    /// How many times this test has started, and the last result of it.
    runs: u32,
    past: Option<Past>,
    /// The start signal is sent.
    going: bool,
    help: bool,
    asking: bool,
    details: bool,
    scroll: usize,
    size: (u16, u16),
    copied: Option<&'static str>,
}

/// A result as text, and what became of its file.
struct Printed {
    text: String,
    saved: Option<Result<String, ()>>,
}

impl Net {
    fn new(work: Work) -> Self {
        Self {
            running: launch(work.clone()),
            work,
            last: None,
            page: Page::Connecting,
            runs: 1,
            past: None,
            going: false,
            help: false,
            asking: false,
            details: false,
            scroll: 0,
            size: (0, 0),
            copied: None,
        }
    }

    fn target(&self) -> &str {
        match &self.work {
            Work::Test(o) => &o.host,
            Work::SelfCheck => "itself",
        }
    }
    fn port(&self) -> u16 {
        match &self.work {
            Work::Test(o) => o.port,
            Work::SelfCheck => 0,
        }
    }
    fn alone(&self) -> bool {
        matches!(self.work, Work::SelfCheck)
    }
    fn text(&self, r: &Report) -> String {
        if self.alone() {
            report::self_check_text(r)
        } else {
            r.text()
        }
    }

    fn restart(&mut self) {
        if let Page::Result(f) = &self.page {
            self.past = f.past();
            self.runs += 1;
        }
        self.running = launch(self.work.clone());
        self.page = Page::Connecting;
        self.going = false;
        self.details = false;
        self.scroll = 0;
        self.copied = None;
    }

    fn start(&mut self) {
        if !self.going {
            self.going = true;
            let _ = self.running.start.send(());
        }
    }

    fn hear(&mut self, j: Job) {
        match j {
            Job::Ready(setup) => {
                if setup.public {
                    self.page = Page::Ask(setup);
                } else {
                    self.start();
                }
            }
            Job::Started(setup) => {
                self.page = Page::Live(Box::new(live::Live::new(*setup, Instant::now())));
            }
            Job::Finished(report, started) => {
                let save = matches!(&self.work, Work::Test(o) if o.save);
                let saved = save.then(|| {
                    let (path, saved) = session::save(&report, &started);
                    saved.map(|()| path.display().to_string()).map_err(drop)
                });
                self.asking = false;
                self.last = Some(Printed {
                    text: self.text(&report),
                    saved: saved.clone(),
                });
                self.page = Page::Result(Box::new(Finished {
                    report: *report,
                    when: stamp(&started),
                    saved,
                    port: self.port(),
                    run: self.runs,
                    before: self.past.clone(),
                }));
            }
            Job::Failed(e) => {
                let at = match &self.page {
                    Page::Live(l) => Some(l.round()),
                    _ => None,
                };
                self.asking = false;
                self.page = Page::Message(Message {
                    problem: readings::problem(&e, at.is_some()).filter(|_| !self.alone()),
                    target: self.target().into(),
                    port: self.port(),
                    detail: format!("{e:#}"),
                    at,
                    code: match &self.work {
                        Work::Test(o) => code_digits(&o.code),
                        Work::SelfCheck => String::new(),
                    },
                    typed: false,
                });
            }
        }
    }
}

impl Screen for Net {
    fn moving(&self) -> bool {
        matches!(self.page, Page::Live(_)) && !self.help
    }

    fn news(&mut self) -> Next {
        let mut next = Next::Stay;
        while let Ok(j) = self.running.jobs.try_recv() {
            self.hear(j);
            next = Next::Redraw;
        }
        if let Page::Live(l) = &mut self.page {
            while let Ok(r) = self.running.readings.try_recv() {
                l.hear(r);
            }
        }
        next
    }

    fn draw(&mut self, p: &mut Pen) {
        self.size = (p.w(), p.h());
        let now = Instant::now();
        let target = &self.target().to_string();
        let alone = self.alone();
        if p.size() == Size::TooSmall {
            let (what, running) = match &self.page {
                Page::Live(l) => ("live test", Some(l.summary(now))),
                Page::Result(_) => ("result", None),
                Page::Message(_) => ("test stopped", None),
                _ => ("connecting", None),
            };
            return pages::too_small(p, what, running.as_deref());
        }
        if self.help {
            return pages::help(p);
        }
        match &mut self.page {
            Page::Connecting => {
                let (title, says) = if self.going {
                    (
                        format!("Connected to {target}"),
                        "The test starts in a second.",
                    )
                } else {
                    (
                        format!("Connecting to {target}"),
                        "This takes 5 seconds at most.",
                    )
                };
                pages::busy(p, "connecting", &title, says);
            }
            Page::Ask(setup) => pages::ask(p, setup, target),
            Page::Live(l) => {
                l.tick(now);
                live::draw(p, l, target, now);
            }
            Page::Result(f) if self.details => result::details(p, f, self.scroll, self.copied),
            Page::Result(f) if alone => pages::self_check(p, &f.report, &f.when, self.copied),
            Page::Result(f) => result::draw(p, f, self.copied),
            Page::Message(m) => pages::message(p, m),
        }
        if self.asking {
            pages::quit_box(p, false);
        }
    }

    /// A new code, alone or in the command the other machine shows.
    fn paste(&mut self, text: &str) {
        let Page::Message(m) = &mut self.page else {
            return;
        };
        let code = text.rsplit("--code").next().unwrap_or(text);
        let code = code_digits(code.split_whitespace().next().unwrap_or(""));
        if m.takes_code() && code.len() == 8 {
            (m.code, m.typed) = (code, true);
        }
    }

    fn key(&mut self, k: KeyEvent) -> Next {
        let running = matches!(self.page, Page::Live(_));
        if self.asking {
            self.asking = false;
            return match k.code {
                KeyCode::Char('y' | 'q') => Next::Quit,
                _ => Next::Redraw,
            };
        }
        match k.code {
            KeyCode::Char('q') if running => {
                self.help = false;
                // Too small to ask on, so nothing would explain a second key.
                if self.size.0 < draw::MIN.0 || self.size.1 < draw::MIN.1 {
                    return Next::Quit;
                }
                self.asking = true;
                return Next::Redraw;
            }
            KeyCode::Char('q') => return Next::Quit,
            KeyCode::Char('?') => {
                self.help = !self.help;
                return Next::Redraw;
            }
            KeyCode::Esc if self.help => {
                self.help = false;
                return Next::Redraw;
            }
            _ if self.help => return Next::Stay,
            _ => {}
        }
        match &mut self.page {
            Page::Ask(_) => match k.code {
                KeyCode::Enter => self.start(),
                KeyCode::Esc => return Next::Back,
                _ => {}
            },
            Page::Result(f) => match k.code {
                KeyCode::Char('d') => self.details = !self.details,
                KeyCode::Esc if self.details => self.details = false,
                KeyCode::Esc => return Next::Back,
                KeyCode::Up => self.scroll = self.scroll.saturating_sub(1),
                KeyCode::Down if self.details => {
                    let n = f.report.params.rounds as usize;
                    let size = if self.size.0 >= 100 && self.size.1 >= 28 {
                        Size::Normal
                    } else {
                        Size::Small
                    };
                    let rows = result::details_rows(f, size, self.size.1);
                    self.scroll = (self.scroll + 1).min(n - rows);
                }
                KeyCode::Char('c') => {
                    self.copied = self.last.as_ref().and_then(|l| copy::copy(&l.text));
                }
                KeyCode::Char('r') => self.restart(),
                _ => {}
            },
            Page::Message(m) if m.takes_code() => match k.code {
                KeyCode::Char(c) if c.is_ascii_digit() => {
                    // The first digit replaces the code that did not work.
                    if !m.typed {
                        m.typed = true;
                        m.code.clear();
                    }
                    if m.code.len() < 8 {
                        m.code.push(c);
                    }
                }
                KeyCode::Backspace => {
                    m.typed = true;
                    m.code.pop();
                }
                KeyCode::Enter if m.code.len() == 8 => {
                    if let Work::Test(o) = &mut self.work {
                        o.code = m.code.clone();
                    }
                    self.restart();
                }
                KeyCode::Esc => return Next::Back,
                _ => {}
            },
            Page::Message(m) => match k.code {
                KeyCode::Char('r') if m.can_retry() => self.restart(),
                KeyCode::Esc => return Next::Back,
                _ => {}
            },
            Page::Connecting => {
                if k.code == KeyCode::Esc {
                    return Next::Back;
                }
            }
            Page::Live(_) => {}
        }
        Next::Redraw
    }
}

// ---------- the waiting machine ----------

struct Serve {
    showing: Showing,
    news: Receiver<News>,
    ended: Receiver<Result<()>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    client: Option<IpAddr>,
    now: Option<Direction>,
    last: Option<Direction>,
    asking: bool,
}

fn until(idle_exit: Duration) -> String {
    let at = std::time::SystemTime::now() + idle_exit;
    ZonedDateTime::try_from(at).map_or("—".into(), |t| t.strftime("%H:%M").to_string())
}

impl Serve {
    fn new(listen: Listen) -> Result<Self> {
        let (tx, news) = mpsc::channel();
        let (server, mut addrs) = session::listen(listen, Log::Send(tx))?;
        // The address the test should use comes first.
        addrs.sort_by_key(|a| match a.1 {
            LinkKind::Wired => 0,
            LinkKind::Unknown | LinkKind::Loopback => 1,
            LinkKind::Wifi => 2,
            LinkKind::Vpn => 3,
            LinkKind::Virtual => 4,
        });
        let showing = Showing {
            addrs,
            port: server.port(),
            code: server.code().into(),
            until: until(session::IDLE_EXIT),
            news: None,
        };
        let stop = server.stop_flag();
        let (tx, ended) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            let _ = tx.send(server.run());
        });
        Ok(Self {
            showing,
            news,
            ended,
            stop,
            thread: Some(thread),
            client: None,
            now: None,
            last: None,
            asking: false,
        })
    }
}

/// Frees the port, so waiting again can use it.
impl Drop for Serve {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Serve {
    fn news(&mut self) -> Next {
        let mut next = Next::Stay;
        while let Ok(n) = self.news.try_recv() {
            next = Next::Redraw;
            match n {
                News::Testing(peer) => {
                    self.client = Some(peer);
                    (self.now, self.last) = (None, None);
                    self.showing.news = None;
                }
                News::Phase(Some(d)) => (self.now, self.last) = (Some(d), Some(d)),
                // Stay on "download" through the short pause before upload.
                News::Phase(None) if self.last == Some(Direction::Download) => {}
                News::Phase(None) => self.now = None,
                News::Finished(_) => self.wait_again(),
                News::EndedEarly(peer, why) => {
                    // A refused client's failure says nothing about a running test.
                    if self.client == Some(peer) {
                        self.wait_again();
                    }
                    let (label, text) = if why == WRONG_CODE {
                        ("refused", format!("{peer} sent a wrong code."))
                    } else {
                        let why = crate::net::client::printable(&why);
                        ("ended early", format!("{peer}: {why}"))
                    };
                    self.showing.news = Some(Shown {
                        label,
                        text,
                        bad: false,
                    });
                }
                News::Refused(peer) => {
                    self.showing.news = Some(Shown {
                        label: "refused",
                        text: format!("{peer} is not private. --allow-public accepts it."),
                        bad: false,
                    });
                }
            }
        }
        next
    }

    /// Keys while the other machine tests with this one.
    fn key(&mut self, k: KeyEvent) -> Do {
        if self.asking {
            self.asking = false;
            if matches!(k.code, KeyCode::Char('y' | 'q')) {
                return Do::Quit;
            }
        } else if k.code == KeyCode::Char('q') {
            self.asking = true;
        }
        Do::Nothing
    }

    fn wait_again(&mut self) {
        self.client = None;
        self.asking = false;
        self.showing.until = until(session::IDLE_EXIT);
    }
}

/// A screen as text, for tests.
#[cfg(test)]
fn text(b: &ratatui::buffer::Buffer) -> String {
    let w = b.area.width as usize;
    let rows = b.content.chunks(w).map(|r| {
        let row: String = r.iter().map(ratatui::buffer::Cell::symbol).collect();
        row.trim_end().to_string() + "\n"
    });
    rows.collect()
}

#[cfg(test)]
mod app_tests {
    use super::*;
    use ratatui::buffer::Buffer;
    use ratatui::layout::Rect;

    fn on(port: u16) -> Listen {
        Listen {
            port,
            bind: Some(std::net::Ipv4Addr::LOCALHOST.into()),
            allow_public: false,
        }
    }
    /// At the opening screen, listening on a free port of this machine only.
    fn app() -> App {
        let defaults = FormDefaults {
            length: 0,
            single: false,
            save: false,
        };
        let mut open = Open::new(&defaults);
        open.how = on(0);
        open.listen();
        App {
            open,
            net: None,
            help: false,
            last: None,
        }
    }
    fn port(a: &App) -> u16 {
        a.open
            .serve
            .as_ref()
            .map_err(String::as_str)
            .unwrap()
            .showing
            .port
    }
    fn typed(a: &mut App, s: &str) {
        for c in s.chars() {
            assert!(!matches!(press(a, KeyCode::Char(c)), Next::Quit));
        }
    }
    fn press(a: &mut App, k: KeyCode) -> Next {
        a.key(KeyEvent::new(k, KeyModifiers::NONE))
    }
    fn seen(a: &mut App) -> String {
        let mut b = Buffer::empty(Rect::new(0, 0, 100, 30));
        a.draw(&mut Pen::new(&mut b, Theme::Mono));
        text(&b)
    }
    fn wait_for(a: &mut App, want: &str) -> String {
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            a.news();
            let t = seen(a);
            if t.contains(want) {
                return t;
            }
            assert!(Instant::now() < end, "no {want:?} in\n{t}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn a_failed_connection_goes_back_to_what_was_typed() {
        // A port nobody listens on.
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let gone = free.local_addr().unwrap().port();
        drop(free);
        let mut a = app();
        assert!(seen(&mut a).contains("Check this machine alone"));
        typed(&mut a, &format!("127.0.0.1:{gone} 4821-7730"));
        press(&mut a, KeyCode::Enter);
        assert!(a.open.serve.is_err(), "still listening during its own test");
        wait_for(&mut a, "Nothing is listening");
        a.paste("netmark 10.0.0.1 --code 1234-5678");
        assert!(seen(&mut a).contains("1234-5678"));
        press(&mut a, KeyCode::Esc);
        let t = seen(&mut a);
        assert!(t.contains(&format!("127.0.0.1:{gone} 4821-7730")), "{t}");
        assert!(t.contains("listening until"), "{t}");
        assert!(matches!(press(&mut a, KeyCode::Esc), Next::Quit));
    }

    #[test]
    fn a_port_in_use_can_be_tried_again() {
        let mut first = app();
        let mut a = app();
        a.open.how = on(port(&first));
        a.open.listen();
        let t = seen(&mut a);
        assert!(
            t.contains("not listening") && t.contains("is in use"),
            "{t}"
        );
        // It can still test, and listen once the port is free.
        typed(&mut a, "10.0.0.1 4821");
        assert!(seen(&mut a).contains("10.0.0.1 4821"));
        first.open.serve = Err(String::new());
        press(&mut a, KeyCode::Up);
        press(&mut a, KeyCode::Enter);
        let t = seen(&mut a);
        assert!(
            t.contains("listening until") && !t.contains("Try listening"),
            "{t}"
        );
    }

    #[test]
    fn every_letter_can_be_typed_from_any_choice() {
        let mut a = app();
        press(&mut a, KeyCode::Down);
        typed(&mut a, "quiet");
        assert_eq!(a.open.entry.typed, "quiet");
        assert!(a.open.chosen == Choice::Test);
        press(&mut a, KeyCode::Char('?'));
        assert!(seen(&mut a).contains("what each number means"));
        press(&mut a, KeyCode::Esc);
        assert!(seen(&mut a).contains("quiet") && !a.help);
        press(&mut a, KeyCode::Tab);
        assert!(seen(&mut a).contains("Default test"));
    }

    #[test]
    fn a_wrong_code_is_reported_on_the_opening_screen() {
        let mut a = app();
        let at = port(&a);
        let refused = std::thread::spawn(move || {
            crate::net::client::Client::connect("127.0.0.1", at, "0000-0000").is_err()
        });
        // One code in a hundred million would be right.
        wait_for(&mut a, "sent a wrong code");
        assert!(refused.join().unwrap());
    }

    #[test]
    fn a_test_from_the_other_machine_takes_over_the_screen() {
        let mut a = app();
        typed(&mut a, "half typed");
        let (at, code) = (
            port(&a),
            a.open
                .serve
                .as_ref()
                .map_err(|_| ())
                .unwrap()
                .showing
                .code
                .clone(),
        );
        let client = crate::net::client::Client::connect("127.0.0.1", at, &code).unwrap();
        wait_for(&mut a, "a test is running");
        press(&mut a, KeyCode::Char('q'));
        assert!(seen(&mut a).contains("Stop the test?"));
        press(&mut a, KeyCode::Char('n'));
        // Esc would quit the opening screen, but not a running test.
        assert!(!matches!(press(&mut a, KeyCode::Esc), Next::Quit));
        drop(client);
        assert!(wait_for(&mut a, "what do you want to do?").contains("half typed"));
    }

    #[test]
    fn a_self_check_can_be_stopped_and_shows_the_live_test() {
        let mut a = app();
        press(&mut a, KeyCode::Down);
        press(&mut a, KeyCode::Enter);
        let t = wait_for(&mut a, "nothing else running");
        assert!(
            t.contains("this machine, not a network") && t.contains("round 1 of 3"),
            "{t}"
        );
        press(&mut a, KeyCode::Char('q'));
        assert!(seen(&mut a).contains("Stop the test?"));
        press(&mut a, KeyCode::Char('x'));
        assert!(!seen(&mut a).contains("Stop the test?"));
        press(&mut a, KeyCode::Char('q'));
        assert!(matches!(press(&mut a, KeyCode::Char('y')), Next::Quit));
    }
}

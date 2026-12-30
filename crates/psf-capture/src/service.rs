//! `psf-capture service`: has the computer start the daemon, and start it
//! again when it crashes.
//!
//! The daemon runs as the person who installs it, so that it finds the same
//! data, catalogs and equipment as when that person starts it. Linux has a
//! systemd unit, macOS a launchd job, and Windows a scheduled task rather
//! than a service, since a service needs that person's password.

use anyhow::{Context, Result, bail};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
#[cfg(any(windows, target_os = "macos"))]
use std::time::{Duration, Instant};

mod update;

#[derive(clap::Subcommand)]
pub enum ServiceCommand {
    /// Starts the daemon now, whenever the computer starts, and again if it
    /// crashes. It takes the place of one installed before.
    Install {
        /// Run in your Windows session for driver dialogs. Automatic for saved ASCOM rigs.
        #[cfg(windows)]
        #[arg(long)]
        at_sign_in: bool,
        /// What `psf-capture run` is to be given, after `--`, such as
        /// `-- --listen 0.0.0.0:7340`.
        #[arg(last = true, value_name = "OPTIONS")]
        options: Vec<String>,
    },
    /// Match the registered service to its journal, without starting the rig.
    Check {
        /// Data folder given to service install.
        #[arg(long)]
        data_dir: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Preview a switch from an existing installation to this release.
    Update {
        /// Directory containing the previously registered psf-capture program.
        #[arg(long)]
        from: PathBuf,
        /// Data folder given to service install.
        #[arg(long)]
        data_dir: Option<PathBuf>,
        /// Change the stopped job. The rig stays stopped.
        #[arg(long)]
        apply: bool,
    },
    /// Stops the daemon until `start`, even if the computer starts anew.
    Stop,
    /// Starts it again.
    Start,
    /// Stops it, and no longer starts it. Its data stays.
    Remove,
}

/// The daemon as the computer is to start it.
#[derive(Debug, Clone, PartialEq)]
struct Job {
    program: String,
    arguments: Vec<String>,
    /// Where it runs, for the paths among its arguments.
    folder: String,
    user: String,
    at_sign_in: bool,
}

/// How long the daemon may take to end.
#[cfg(any(windows, target_os = "macos"))]
const ENDS: Duration = Duration::from_secs(30);

fn text(path: &Path) -> Result<String> {
    let text = path.to_str();
    let text = text.with_context(|| format!("{} is not Unicode", path.display()))?;
    // nothing that starts a program at boot has a way to write one
    if text.contains(['\n', '\r', '"']) {
        bail!("{text} has a line break or a quotation mark in it");
    }
    Ok(text.to_owned())
}

/// The file whose presence ends a daemon that the task scheduler started,
/// which can only be killed otherwise.
fn quit_file() -> Result<PathBuf> {
    let folder = dirs::data_local_dir().context("This system names no local data folder")?;
    Ok(folder.join("psf-capture").join("stop"))
}

/// The options with where the data is, and where the log goes on a system
/// that keeps none.
fn arguments(
    options: &[String],
    data: &Path,
    quit: Option<&Path>,
    log: bool,
) -> Result<Vec<String>> {
    let has = |flag: &str| {
        let with = format!("{flag}=");
        options.iter().any(|o| o == flag || o.starts_with(&with))
    };
    if options.iter().any(|o| o.contains(['\n', '\r'])) {
        bail!("An option has a line break in it");
    }
    let mut arguments = vec!["run".to_owned()];
    if has("--service-journal") || has("--quit-file") {
        bail!("The service manages its journal and quit file");
    }
    // Clap already validated these options. Pin even an explicitly
    // relative data folder to the one checked at installation.
    let mut it = options.iter();
    while let Some(option) = it.next() {
        if option == "--data-dir" {
            it.next();
        } else if !option.starts_with("--data-dir=") {
            arguments.push(option.clone());
        }
    }
    arguments.extend(["--data-dir".into(), text(data)?]);
    if log && !has("--log-file") {
        arguments.extend(["--log-file".into(), text(&data.join("daemon.log"))?]);
    }
    if let Some(quit) = quit {
        arguments.extend(["--quit-file".into(), text(quit)?]);
    }
    Ok(arguments)
}

/// A command-line setup takes precedence over the saved rig, as in run.
fn needs_desktop(data: &Path, named: Option<capture_types::Setup>) -> bool {
    named
        .or_else(|| {
            let bytes = std::fs::read(data.join(crate::equipment::FILE)).ok()?;
            serde_json::from_slice(&bytes).ok()
        })
        .is_some_and(|setup| setup.ascom_drivers().next().is_some())
}

fn job(options: &[String], data: &Path, at_sign_in: bool) -> Result<Job> {
    let quit = cfg!(windows).then(quit_file).transpose()?;
    let program = std::env::current_exe().context("Could not find this program's own file")?;
    Ok(Job {
        program: text(&program)?,
        arguments: arguments(options, data, quit.as_deref(), !cfg!(target_os = "linux"))?,
        folder: text(&std::env::current_dir()?)?,
        user: user()?,
        at_sign_in,
    })
}

/// Runs a program, with `input` to read, and returns what it said.
fn ran(program: &str, arguments: &[&str], input: &str) -> Result<String> {
    let mut child = Command::new(program)
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("Could not run {program}"))?;
    // sudo asks for the password at the terminal, not here
    let _ = child
        .stdin
        .take()
        .map(|mut to| to.write_all(input.as_bytes()));
    let done = child.wait_with_output()?;
    let said = |bytes: &[u8]| String::from_utf8_lossy(bytes).trim().to_owned();
    if !done.status.success() {
        let why = [said(&done.stderr), said(&done.stdout)].join(" ");
        bail!("{program} {}: {}", arguments.join(" "), why.trim());
    }
    #[cfg(windows)]
    if program == "schtasks" && arguments.first() == Some(&"/query") && arguments.contains(&"/xml")
    {
        return task_xml(&done.stdout);
    }
    Ok(said(&done.stdout))
}

/// A redirected Task Scheduler export may arrive as UTF-16. Refuse a
/// lossy conversion, since the original arguments must survive an update.
#[cfg(any(windows, test))]
fn task_xml(raw: &[u8]) -> Result<String> {
    let xml = if raw.starts_with(&[0xff, 0xfe]) || raw.starts_with(b"<\0") {
        let (words, tail) = raw.as_chunks::<2>();
        if !tail.is_empty() {
            bail!("Incomplete Task Scheduler output");
        }
        let units = words.iter().copied().map(u16::from_le_bytes);
        String::from_utf16(&units.collect::<Vec<_>>())?
    } else {
        std::str::from_utf8(raw)?.to_owned()
    };
    let xml = xml.trim_start_matches('\u{feff}').trim();
    if !xml.starts_with('<') || xml.contains('\0') {
        bail!("Invalid Task Scheduler output");
    }
    Ok(xml.to_owned())
}

/// Read only the generated journal label and trigger. A job definition can
/// contain private driver options. Never print its contents or arguments.
fn binding(definition: &str) -> Result<(&str, bool)> {
    let flag = "--service-journal=";
    let mut hits = definition.match_indices(flag);
    let Some((start, _)) = hits.next() else {
        bail!("No journal binding. Reinstall from the intended data folder.")
    };
    let value = &definition[start + flag.len()..];
    let delim = |c: char| c.is_whitespace() || matches!(c, '"' | '<' | '>');
    let id = value.split(delim).next().unwrap_or_default();
    if hits.next().is_some()
        || definition[..start]
            .chars()
            .next_back()
            .is_some_and(|c| !delim(c))
        || id.len() != 32
        || !id.bytes().all(|b| b.is_ascii_hexdigit())
    {
        bail!("Check the registered service options.")
    }
    Ok((id, definition.contains("<LogonTrigger")))
}

fn check(data: PathBuf, definition: &str, json: bool) -> Result<()> {
    let (expected, sign_in) = binding(definition)?;
    let path = data.join(super::JOURNAL);
    capture_store::Journal::check_service(&path, expected)
        .with_context(|| format!("Check the installed journal at {}", path.display()))?;
    let file = capture_store::Journal::inspect_checkpoint(&path)?;
    let last = file
        .as_ref()
        .map(|f| f.pending.as_ref().map_or(&f.current, |p| &p.previous));
    let pending = file.as_ref().is_some_and(|f| f.pending.is_some());
    let starts = file.as_ref().map_or(0, |f| f.starts_without_sample);
    let latest = file.as_ref().and_then(|f| f.last_start.as_ref());
    let trigger = if sign_in { "sign-in" } else { "boot" };
    if json {
        let status = serde_json::json!({
            "data_dir":data, "start":trigger, "journal":"matched",
            "last_seen_ms":last.map(|p| p.at_ms), "clean":last.map(|p| p.clean),
            "session":last.map(|p| &p.session), "pending_review":pending,
            "starts_without_sample":starts, "last_start":latest,
        });
        println!("{}", serde_json::to_string_pretty(&status)?);
    } else {
        println!(
            "Start  {trigger}\nData   {}\nJournal matched",
            data.display()
        );
        if let Some(e) = latest {
            println!(
                "Startup incomplete  {}  ({starts} since last sample)",
                super::recovery::time(e.at_ms)
            );
        }
        if let Some(point) = last {
            let end = if pending {
                "review pending"
            } else if point.clean {
                "clean shutdown"
            } else {
                "last active"
            };
            println!(
                "Last seen  {}  {end}\nSession  {}",
                super::recovery::time(point.at_ms),
                point.session
            );
        } else {
            println!("No checkpoint yet");
        }
    }
    Ok(())
}

pub fn run(
    command: ServiceCommand,
    data: impl FnOnce(&[String]) -> Result<(PathBuf, Option<capture_types::Setup>)>,
) -> Result<()> {
    let said = match command {
        ServiceCommand::Install {
            options,
            #[cfg(windows)]
            at_sign_in,
        } => {
            #[cfg(not(windows))]
            let at_sign_in = false;
            let (data, named) = data(&options)?;
            let data = std::path::absolute(data)?;
            let at_sign_in = at_sign_in || (cfg!(windows) && needs_desktop(&data, named));
            let mut job = job(&options, &data, at_sign_in)?;
            let journal = capture_store::Journal::open(&data.join(super::JOURNAL))?;
            let id = journal.service_identity()?;
            drop(journal);
            job.arguments.push(format!("--service-journal={id}"));
            system::install(&job)?;
            format!(
                "The daemon runs as {} and starts {}. Its data is in {}. {}",
                job.user,
                if job.at_sign_in {
                    "at sign-in"
                } else {
                    "with the computer"
                },
                data.display(),
                system::LOG
            )
        }
        ServiceCommand::Check { data_dir, json } => {
            let folder = std::path::absolute(super::data_location(data_dir)?)?;
            let definition =
                system::definition().context("Cannot read the installed Capture service")?;
            return check(folder, &definition, json);
        }
        ServiceCommand::Update {
            from,
            data_dir,
            apply,
        } => {
            let folder = std::path::absolute(super::data_location(data_dir)?)?;
            return update::run(&folder, &from, apply);
        }
        ServiceCommand::Stop => {
            system::stop()?;
            "The daemon is stopped until: psf-capture service start".into()
        }
        ServiceCommand::Start => {
            system::start()?;
            "The daemon is started".into()
        }
        ServiceCommand::Remove => {
            system::remove()?;
            "The daemon no longer starts with the computer. Its data is still there".into()
        }
    };
    println!("{said}");
    Ok(())
}

/// Waits until something is so.
#[cfg(any(windows, target_os = "macos"))]
fn within(limit: Duration, is: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + limit;
    while !is() {
        if Instant::now() > deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    true
}

#[cfg(not(windows))]
fn user() -> Result<String> {
    if ran("id", &["-u"], "")? == "0" && std::env::var_os("SUDO_USER").is_some() {
        bail!(
            "Run this without sudo, as the person the daemon is to run as. It asks for the \
             password itself"
        );
    }
    ran("id", &["-un"], "")
}

/// Does what only the administrator may.
#[cfg(not(windows))]
fn as_root(arguments: &[&str], input: &str) -> Result<String> {
    if ran("id", &["-u"], "")? == "0" {
        return ran(arguments[0], &arguments[1..], input);
    }
    ran("sudo", arguments, input)
}

#[cfg(windows)]
fn user() -> Result<String> {
    let name = |key| std::env::var(key).with_context(|| format!("{key} is not set"));
    Ok(format!("{}\\{}", name("USERDOMAIN")?, name("USERNAME")?))
}

/// Stage a complete definition beside the original. A lost process must
/// leave either the old job or the new one at the registered path.
#[cfg(not(windows))]
fn write_job(destination: &str, definition: &str) -> Result<()> {
    let parent = Path::new(destination)
        .parent()
        .context("Missing service folder")?;
    let pattern = text(&parent.join(".psf-capture.XXXXXXXX"))?;
    let tmp = as_root(&["mktemp", &pattern], "")?;
    let path = Path::new(&tmp);
    if path.parent() != Some(parent)
        || !path
            .file_name()
            .is_some_and(|p| p.to_string_lossy().starts_with(".psf-capture."))
    {
        bail!("Could not stage the service definition");
    }
    let result = (|| {
        let wrote = as_root(&["tee", &tmp], definition)
            .map_err(|_| anyhow::anyhow!("Could not write the staged service"))?;
        if wrote != definition.trim() {
            bail!("Incomplete service definition");
        }
        as_root(&["chmod", "0644", &tmp], "")?;
        as_root(&["mv", "-f", &tmp, destination], "").map(drop)
    })();
    if result.is_err() {
        let _ = as_root(&["rm", "-f", &tmp], "");
    }
    result
}

#[cfg(target_os = "linux")]
mod system {
    use super::*;

    pub const LOG: &str = "Its log: journalctl -u psf-capture -f";
    const UNIT: &str = "/etc/systemd/system/psf-capture.service";
    const NAME: &str = "psf-capture.service";

    pub fn definition() -> Result<String> {
        Ok(std::fs::read_to_string(UNIT)?)
    }

    pub fn stopped(_: &str) -> Result<bool> {
        let state = ran(
            "systemctl",
            &[
                "show",
                NAME,
                "--property=ActiveState,UnitFileState,DropInPaths",
            ],
            "",
        )?;
        let has = |s: &str| state.lines().any(|l| l == s);
        Ok(has("ActiveState=inactive")
            && has("UnitFileState=disabled")
            && !state
                .lines()
                .any(|s| s.starts_with("DropInPaths=") && s != "DropInPaths="))
    }

    pub fn replace(definition: &str) -> Result<()> {
        write_job(UNIT, definition)?;
        as_root(&["systemctl", "daemon-reload"], "").map(drop)
    }

    pub fn install(job: &Job) -> Result<()> {
        as_root(&["tee", UNIT], &unit(job))?;
        as_root(&["systemctl", "daemon-reload"], "")?;
        as_root(&["systemctl", "enable", NAME], "")?;
        // one that runs already takes the new options
        as_root(&["systemctl", "restart", NAME], "")?;
        Ok(())
    }

    pub fn stop() -> Result<()> {
        as_root(&["systemctl", "disable", "--now", NAME], "").map(drop)
    }

    pub fn start() -> Result<()> {
        as_root(&["systemctl", "enable", "--now", NAME], "").map(drop)
    }

    pub fn remove() -> Result<()> {
        stop()?;
        as_root(&["rm", UNIT], "")?;
        as_root(&["systemctl", "daemon-reload"], "").map(drop)
    }
}

#[cfg(target_os = "macos")]
mod system {
    use super::*;

    pub const LOG: &str = "Its log is daemon.log there";
    const LABEL: &str = "io.github.theatrus.psf-capture";
    const FILE: &str = "/Library/LaunchDaemons/io.github.theatrus.psf-capture.plist";

    pub fn definition() -> Result<String> {
        Ok(std::fs::read_to_string(FILE)?)
    }

    fn target() -> String {
        format!("system/{LABEL}")
    }

    fn runs() -> bool {
        ran("launchctl", &["print", &target()], "").is_ok()
    }

    fn end() -> Result<()> {
        if runs() {
            as_root(&["launchctl", "bootout", &target()], "")?;
        }
        match within(ENDS, || !runs()) {
            true => Ok(()),
            false => bail!("The daemon does not stop"),
        }
    }

    pub fn stopped(_: &str) -> Result<bool> {
        if runs() {
            return Ok(false);
        }
        let disabled = ran("launchctl", &["print-disabled", "system"], "")?;
        Ok(disabled.lines().any(|line| {
            let Some((key, value)) = line.split_once("=>") else {
                return false;
            };
            key.trim().trim_matches('"') == LABEL
                && matches!(value.trim_end_matches(',').trim(), "disabled" | "true")
        }))
    }

    pub fn replace(definition: &str) -> Result<()> {
        write_job(FILE, definition)
    }

    pub fn install(job: &Job) -> Result<()> {
        end()?;
        as_root(&["tee", FILE], &property_list(LABEL, job))?;
        start()
    }

    pub fn stop() -> Result<()> {
        installed()?;
        as_root(&["launchctl", "disable", &target()], "")?;
        end()
    }

    pub fn start() -> Result<()> {
        installed()?;
        as_root(&["launchctl", "enable", &target()], "")?;
        if !runs() {
            as_root(&["launchctl", "bootstrap", "system", FILE], "")?;
        }
        Ok(())
    }

    pub fn remove() -> Result<()> {
        installed()?;
        end()?;
        as_root(&["rm", FILE], "").map(drop)
    }

    fn installed() -> Result<()> {
        match Path::new(FILE).exists() {
            true => Ok(()),
            false => bail!("It is not installed: psf-capture service install"),
        }
    }
}

#[cfg(windows)]
mod system {
    use super::*;

    pub const LOG: &str = "Its log is daemon.log there";
    const NAME: &str = "PSF Capture";

    pub fn definition() -> Result<String> {
        // Schtasks emits XML in the local encoding or UTF-16. The only
        // fields used here are ASCII. Strip the latter's NUL padding.
        ran("schtasks", &["/query", "/tn", NAME, "/xml"], "")
    }

    fn tasks(arguments: &[&str]) -> Result<()> {
        let done = ran("schtasks", arguments, "");
        done.context("Do this in a terminal that was opened as administrator")?;
        Ok(())
    }

    fn installed() -> bool {
        ran("schtasks", &["/query", "/tn", NAME], "").is_ok()
    }

    pub fn install(job: &Job) -> Result<()> {
        if installed() {
            stop()?;
        }
        replace(&task(job))?;
        start()
    }

    pub fn stopped(definition: &str) -> Result<bool> {
        update::task_disabled(definition)
    }

    pub fn replace(task: &str) -> Result<()> {
        let mut file = tempfile::Builder::new()
            .prefix("psf-capture-")
            .suffix(".xml")
            .tempfile()?;
        let units = task.encode_utf16().flat_map(u16::to_le_bytes);
        let bytes: Vec<u8> = [0xff, 0xfe].into_iter().chain(units).collect();
        file.write_all(&bytes)?;
        file.flush()?;
        let path = file.into_temp_path();
        tasks(&["/create", "/tn", NAME, "/xml", &text(&path)?, "/f"])
    }

    pub fn stop() -> Result<()> {
        // or it would be started again within a minute
        tasks(&["/change", "/tn", NAME, "/disable"])?;
        let quit = quit_file()?;
        std::fs::create_dir_all(quit.parent().context("It has no folder")?)?;
        std::fs::write(&quit, "")?;
        // the daemon removes the file last
        if !within(ENDS, || !quit.exists()) {
            // it does not run, or hangs
            let _ = tasks(&["/end", "/tn", NAME]);
            let _ = std::fs::remove_file(&quit);
        }
        Ok(())
    }

    pub fn start() -> Result<()> {
        tasks(&["/change", "/tn", NAME, "/enable"])?;
        tasks(&["/run", "/tn", NAME])
    }

    pub fn remove() -> Result<()> {
        stop()?;
        tasks(&["/delete", "/tn", NAME, "/f"])
    }
}

/// An argument in a unit's command.
#[cfg(any(target_os = "linux", test))]
fn for_systemd(argument: &str) -> String {
    let mut quoted = String::from("\"");
    for c in argument.chars() {
        match c {
            '"' | '\\' => quoted.extend(['\\', c]),
            '%' | '$' => quoted.extend([c, c]),
            c => quoted.push(c),
        }
    }
    quoted + "\""
}

#[cfg(any(target_os = "linux", test))]
fn unit(job: &Job) -> String {
    let command = std::iter::once(&job.program).chain(&job.arguments);
    let command: Vec<_> = command.map(|a| for_systemd(a)).collect();
    format!(
        "[Unit]\n\
         Description=PSF Capture, which runs a telescope rig\n\
         # mounts are told the computer's time\n\
         After=network.target time-sync.target\n\
         # a daemon that crashes often is still started again\n\
         StartLimitIntervalSec=0\n\
         \n\
         [Service]\n\
         Type=exec\n\
         User={user}\n\
         WorkingDirectory={folder}\n\
         ExecStart={command}\n\
         Restart=always\n\
         RestartSec=5\n\
         # the mount's watchdog has to outlive the daemon\n\
         KillMode=process\n\
         TimeoutStopSec=30\n\
         \n\
         [Install]\n\
         WantedBy=multi-user.target\n",
        user = job.user,
        folder = job.folder.replace('%', "%%"),
        command = command.join(" "),
    )
}

#[cfg(any(windows, target_os = "macos", test))]
fn for_xml(text: &str) -> String {
    let text = text.replace('&', "&amp;").replace('<', "&lt;");
    text.replace('>', "&gt;").replace('"', "&quot;")
}

#[cfg(any(target_os = "macos", test))]
fn property_list(label: &str, job: &Job) -> String {
    let command = std::iter::once(&job.program).chain(&job.arguments);
    let command: Vec<_> = command
        .map(|a| format!("    <string>{}</string>\n", for_xml(a)))
        .collect();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>{label}</string>
  <key>UserName</key><string>{user}</string>
  <key>WorkingDirectory</key><string>{folder}</string>
  <key>ProgramArguments</key>
  <array>
{command}  </array>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <!-- the mount's watchdog has to outlive the daemon -->
  <key>AbandonProcessGroup</key><true/>
  <key>ExitTimeOut</key><integer>30</integer>
</dict>
</plist>
"#,
        user = for_xml(&job.user),
        folder = for_xml(&job.folder),
        command = command.concat(),
    )
}

/// An argument as programs on Windows take a command line apart.
#[cfg(any(windows, test))]
fn for_windows(argument: &str) -> String {
    if !argument.is_empty() && !argument.contains([' ', '\t', '"']) {
        return argument.to_owned();
    }
    let (mut quoted, mut slashes) = (String::from("\""), 0);
    for c in argument.chars() {
        // those before a quotation mark count double
        if c == '"' {
            quoted.push_str(&"\\".repeat(slashes + 1));
        }
        slashes = if c == '\\' { slashes + 1 } else { 0 };
        quoted.push(c);
    }
    quoted + &"\\".repeat(slashes) + "\""
}

/// The first trigger is boot or this user's sign-in. The second starts
/// the daemon again: Windows does nothing while the task runs, and its own
/// way to restart a task is only for one that could not be started.
#[cfg(any(windows, test))]
fn task(job: &Job) -> String {
    let arguments: Vec<_> = job.arguments.iter().map(|a| for_windows(a)).collect();
    let user = for_xml(&job.user);
    let (trigger, logon) = if job.at_sign_in {
        (
            format!("<LogonTrigger><Enabled>true</Enabled><UserId>{user}</UserId></LogonTrigger>"),
            "InteractiveToken",
        )
    } else {
        (
            "<BootTrigger><Enabled>true</Enabled></BootTrigger>".into(),
            "S4U",
        )
    };
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.4" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>Runs a telescope rig</Description></RegistrationInfo>
  <Triggers>
    {trigger}
    <TimeTrigger>
      <Repetition><Interval>PT1M</Interval><StopAtDurationEnd>false</StopAtDurationEnd></Repetition>
      <StartBoundary>2020-01-01T00:00:00</StartBoundary>
      <Enabled>true</Enabled>
    </TimeTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <UserId>{user}</UserId>
      <LogonType>{logon}</LogonType>
      <RunLevel>LeastPrivilege</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>true</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <Hidden>false</Hidden>
    <RunOnlyIfIdle>false</RunOnlyIfIdle>
    <WakeToRun>false</WakeToRun>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>5</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{program}</Command>
      <Arguments>{arguments}</Arguments>
      <WorkingDirectory>{folder}</WorkingDirectory>
    </Exec>
  </Actions>
</Task>
"#,
        program = for_xml(&job.program),
        arguments = for_xml(&arguments.join(" ")),
        folder = for_xml(&job.folder),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a_job() -> Job {
        let options = ["--filters", "L,R & B", "--images", r"D:\my images\"];
        Job {
            program: "/opt/psf capture/psf-capture".into(),
            arguments: options.map(String::from).into(),
            folder: "/home/ada/100%".into(),
            user: "ada".into(),
            at_sign_in: false,
        }
    }

    #[test]
    fn the_data_and_the_log_are_named_unless_the_options_do() {
        let data = Path::new("data");
        let made = |options: &[&str], log| {
            let options: Vec<_> = options.iter().map(|o| (*o).to_owned()).collect();
            arguments(&options, data, None, log).unwrap()
        };
        assert_eq!(
            made(&["--simulate"], false),
            ["run", "--simulate", "--data-dir", "data"]
        );
        let log = data.join("daemon.log");
        let logs = made(&["--data-dir=here"], true);
        assert_eq!(
            logs,
            [
                "run",
                "--data-dir",
                "data",
                "--log-file",
                log.to_str().unwrap()
            ]
        );
        let all = ["--data-dir", "here", "--log-file", "there"];
        assert_eq!(
            made(&all, true)[1..],
            ["--log-file", "there", "--data-dir", "data"]
        );
        assert!(arguments(&["--service-journal=bad".into()], data, None, false).is_err());
        assert!(text(Path::new("a\nb")).is_err());
    }

    #[test]
    fn systemd_reads_the_arguments_as_they_are() {
        assert_eq!(for_systemd(r#"a "b" \ 5% $x"#), r#""a \"b\" \\ 5%% $$x""#);
        let unit = unit(&a_job());
        let command = r#"ExecStart="/opt/psf capture/psf-capture" "--filters" "L,R & B" "--images" "D:\\my images\\""#;
        assert!(unit.lines().any(|line| line == command), "{unit}");
        assert!(
            unit.lines()
                .any(|line| line == "WorkingDirectory=/home/ada/100%%")
        );
        assert!(unit.lines().any(|line| line == "KillMode=process"));
    }

    #[test]
    fn ascom_uses_the_signed_in_session_and_never_a_boot_trigger() {
        let folder = tempfile::tempdir().unwrap();
        assert!(!needs_desktop(folder.path(), None));
        std::fs::write(folder.path().join(crate::equipment::FILE),r#"{"main_camera":{"model":"Simulator","driver":{"via":"ascom","device":{"prog_id":"ASCOM.Simulator.Camera","bits":32}}}}"#).unwrap();
        assert!(needs_desktop(folder.path(), None));
        assert!(!needs_desktop(
            folder.path(),
            Some(capture_types::Setup::default())
        ));
        let mut job = a_job();
        let boot = task(&job);
        assert!(boot.contains("<BootTrigger>") && boot.contains("<LogonType>S4U</LogonType>"));
        assert!(!boot.contains("<LogonTrigger>"));
        job.at_sign_in = true;
        job.user = "home\\Ada & Tom".into();
        let sign = task(&job);
        assert!(
            sign.contains(
                "<LogonTrigger><Enabled>true</Enabled><UserId>home\\Ada &amp; Tom</UserId>"
            )
        );
        assert!(sign.contains("<LogonType>InteractiveToken</LogonType>"));
        assert!(!sign.contains("BootTrigger") && !sign.contains("S4U"));
    }

    #[test]
    fn generated_jobs_bind_the_intended_journal_without_disclosing_arguments() {
        let folder = tempfile::tempdir().unwrap();
        let journal = capture_store::Journal::open(&folder.path().join(crate::JOURNAL)).unwrap();
        let id = journal.service_identity().unwrap();
        let mut job = a_job();
        assert!(binding(&task(&job)).is_err());
        job.arguments.push(format!("--service-journal={id}"));
        for definition in [unit(&job), task(&job), property_list("label", &job)] {
            assert_eq!(binding(&definition).unwrap(), (id.as_str(), false));
            check(folder.path().to_owned(), &definition, true).unwrap();
            let other = tempfile::tempdir().unwrap();
            assert!(check(other.path().to_owned(), &definition, false).is_err());
            assert!(!other.path().join(crate::JOURNAL).exists());
        }
        job.at_sign_in = true;
        assert_eq!(binding(&task(&job)).unwrap(), (id.as_str(), true));
        job.arguments.push("--service-journal=credentials".into());
        let why = binding(&task(&job)).unwrap_err().to_string();
        assert!(!why.contains("credentials") && !why.contains(&id));
        assert!(binding(&format!("garbage--service-journal={id}")).is_err());
    }

    #[test]
    fn launchd_and_windows_get_them_too() {
        let list = property_list("label", &a_job());
        assert!(list.contains("<string>L,R &amp; B</string>"), "{list}");
        assert_eq!(for_windows("plain"), "plain");
        assert_eq!(for_windows(r"C:\a b\"), r#""C:\a b\\""#);
        assert_eq!(for_windows(r#"a\"b"#), r#""a\\\"b""#);
        let task = task(&a_job());
        let arguments = r"--filters &quot;L,R &amp; B&quot; --images &quot;D:\my images\\&quot;";
        assert!(task.contains(arguments), "{task}");
    }
}

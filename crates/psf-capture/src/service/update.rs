//! Retarget a stopped, journal-bound service to a side-by-side release.
//! No download, driver probing, binary overwrite or implicit service start.
use super::{binding, system, text};
use crate::{JOURNAL, watchdog};
use anyhow::{Context, Result, bail, ensure};
use capture_store::Journal;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq)]
enum Format {
    #[cfg(any(target_os = "linux", test))]
    Unit,
    #[cfg(any(target_os = "macos", test))]
    Plist,
    #[cfg(any(windows, test))]
    Task,
}

#[cfg(target_os = "linux")]
const FORMAT: Format = Format::Unit;
#[cfg(target_os = "macos")]
const FORMAT: Format = Format::Plist;
#[cfg(windows)]
const FORMAT: Format = Format::Task;

fn unique<'a>(doc: &'a str, prefix: &str) -> Result<&'a str> {
    let (_, rest) = doc.split_once(prefix).context("Unrecognized startup job")?;
    ensure!(!rest.contains(prefix), "Ambiguous startup job");
    Ok(rest)
}

#[cfg(any(windows, test))]
fn inner<'a>(doc: &'a str, tag: &str) -> Result<&'a str> {
    let rest = unique(doc, &format!("<{tag}>"))?;
    let (inner, _) = rest
        .split_once(&format!("</{tag}>"))
        .context("Invalid startup job")?;
    Ok(inner)
}

#[cfg(any(windows, test))]
fn task_arguments(doc: &str) -> Result<String> {
    Ok(inner(doc, "Arguments")?.replace("&quot;", "\""))
}

/// On macOS a temporary path can be written under /var but read back
/// under /private/var. Resolve the two parent folders, never the binary
/// by itself. A symlink to one program in another release does not bind
/// the companion worker in the same directory.
#[cfg(any(target_os = "macos", test))]
fn plist_program(line: &str, from: &str) -> bool {
    let Some(encoded) = line
        .strip_prefix("<string>")
        .and_then(|s| s.strip_suffix("</string>"))
    else {
        return false;
    };
    if encoded == super::for_xml(from) {
        return true;
    }
    let name = encoded
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&");
    if super::for_xml(&name) != encoded {
        return false;
    }
    let (listed, source) = (Path::new(&name), Path::new(from));
    if !listed.is_absolute() || !source.is_absolute() || listed.file_name() != source.file_name() {
        return false;
    }
    let resolve = |p: &Path| p.parent()?.canonicalize().ok();
    matches!((resolve(listed),resolve(source)),(Some(a),Some(b)) if a==b)
}

/// Match the generated command, including its exact installed data path.
/// Replacing an executable path elsewhere (for example in a camera option)
/// could silently change a second setting.
fn retarget(format: Format, doc: &str, data: &str, from: &str, to: &str) -> Result<String> {
    let (id, _) = binding(doc)?;
    let label = format!("--service-journal={id}");
    let (old, new) = match format {
        #[cfg(any(target_os = "linux", test))]
        Format::Unit => {
            use super::for_systemd as quote;
            let command = unique(doc, "\nExecStart=")?
                .lines()
                .next()
                .context("Missing command")?;
            ensure!(
                command.starts_with(&format!("{} \"run\" ", quote(from)))
                    && command.contains(&format!(" \"--data-dir\" {} ", quote(data)))
                    && command.ends_with(&quote(&label)),
                "Check the installed program and data folder"
            );
            (
                format!("\nExecStart={}", quote(from)),
                format!("\nExecStart={}", quote(to)),
            )
        }
        #[cfg(any(target_os = "macos", test))]
        Format::Plist => {
            let item = |s: &str| format!("<string>{}</string>", super::for_xml(s));
            let head = "<key>ProgramArguments</key>\n  <array>\n";
            let command = unique(doc, head)?
                .split_once("</array>")
                .context("Missing arguments")?
                .0;
            let items: Vec<_> = command
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .collect();
            let installed = *items.first().context("Missing installed program")?;
            let flag = item("--data-dir");
            let path = item(data);
            ensure!(
                plist_program(installed, from)
                    && items.get(1).copied() == Some(item("run").as_str())
                    && items
                        .windows(2)
                        .any(|p| p == [flag.as_str(), path.as_str()])
                    && items.last().copied() == Some(item(&label).as_str()),
                "Check the installed program and data folder"
            );
            let indent = &command[..command.len() - command.trim_start().len()];
            (
                format!("{head}{indent}{installed}"),
                format!("{head}{indent}{}", item(to)),
            )
        }
        #[cfg(any(windows, test))]
        Format::Task => {
            use super::{for_windows, for_xml};
            let exec = inner(doc, "Exec")?;
            let args = task_arguments(exec)?;
            let path = for_xml(&for_windows(data)).replace("&quot;", "\"");
            ensure!(
                inner(exec, "Command")? == for_xml(from)
                    && args.starts_with("run ")
                    && args.contains(&format!(" --data-dir {path} "))
                    && args.ends_with(&label),
                "Check the installed program and data folder"
            );
            let first = |s: &str| format!("<Command>{}</Command>", for_xml(s));
            (first(from), first(to))
        }
    };
    unique(doc, &old)?;
    Ok(doc.replacen(&old, &new, 1))
}

#[cfg(any(windows, test))]
pub(super) fn task_disabled(doc: &str) -> Result<bool> {
    Ok(inner(inner(doc, "Settings")?, "Enabled")? == "false")
}

/// Both documents are exports of the task, with only the program
/// changed for a forward switch. Compare the complete security context
/// and schedule. The scheduler may omit default principal elements.
#[cfg(any(windows, test))]
fn same_task(expected: &str, read: &str) -> Result<bool> {
    for key in [
        "Principals",
        "Triggers",
        "Settings",
        "Command",
        "WorkingDirectory",
    ] {
        if inner(expected, key)? != inner(read, key)? {
            return Ok(false);
        }
    }
    let user = inner(inner(expected, "Principals")?, "UserId")?;
    ensure!(!user.is_empty(), "Check the task account");
    Ok(binding(expected)? == binding(read)?
        && task_arguments(expected)? == task_arguments(read)?
        && task_disabled(expected)?
        && task_disabled(read)?)
}

fn same_job(expected: &str, read: &str) -> Result<bool> {
    #[cfg(windows)]
    return same_task(expected, read);
    #[cfg(not(windows))]
    Ok(expected == read)
}

/// A read-back failure is also a failed update. Keep the original text
/// in memory and verify the restoration before claiming rollback.
fn switch(
    old: &str,
    new: &str,
    read: impl Fn() -> Result<String>,
    write: impl Fn(&str) -> Result<()>,
) -> Result<()> {
    ensure!(
        read()? == old,
        "The startup job changed. Preview the update again"
    );
    // Check every required part before the first write. Only use fixed
    // error labels here. A scheduler error may contain private options.
    ensure!(
        same_job(old, old)? && same_job(new, new)?,
        "Check the stopped startup job"
    );
    let put = |doc: &str| -> std::result::Result<(), &'static str> {
        write(doc).map_err(|_| "registration")?;
        let saved = read().map_err(|_| "reading the stopped job")?;
        match same_job(doc, &saved) {
            Ok(true) => Ok(()),
            Ok(false) => Err("checking the saved settings"),
            Err(_) => Err("parsing the saved settings"),
        }
    };
    if let Err(stage) = put(new) {
        if read().is_ok_and(|doc| same_job(old, &doc).unwrap_or(false)) {
            bail!("Update failed during {stage}. The original job is unchanged")
        }
        if let Err(why) = put(old) {
            bail!(
                "Update failed during {stage}. Restoration failed during {why}. Leave the service stopped and reinstall the original job"
            )
        }
        bail!("Update failed during {stage}. Restored the original job");
    }
    Ok(())
}

fn idle(file: &capture_store::CheckpointFile) -> bool {
    use capture_types::{CoverPosition, EquipmentReading as R, LampState};
    let p = &file.current;
    p.clean
        && file.starts_without_sample == 0
        && file.last_start.is_none()
        && p.version != 0
        && p.runs.is_empty()
        && p.plan.is_none()
        && file.pending.is_none()
        && file.interrupted_copy.is_none()
        && file.unfinished.is_empty()
        && !file.truncated
        && file.tasks.is_empty()
        && !p.devices.iter().any(|device| {
            device.operation.is_some()
                || matches!(
                    device.reading,
                    Some(
                        R::Camera {
                            busy: Some(true),
                            ..
                        } | R::Mount { slewing: true, .. }
                            | R::Mount { tracking: true, .. }
                            | R::Rotator { moving: true, .. }
                            | R::Focuser { moving: true, .. }
                            | R::FilterWheel { moving: true, .. }
                            | R::CoverCalibrator {
                                cover: CoverPosition::Moving,
                                ..
                            }
                            | R::CoverCalibrator {
                                lamp: LampState::Changing | LampState::Ready,
                                ..
                            }
                    )
                )
        })
}

fn release(folder: &Path) -> Result<PathBuf> {
    let binary = |name: &str| folder.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    let program = binary("psf-capture");
    for path in [&program, &binary("regain-device")] {
        let info = path
            .metadata()
            .with_context(|| format!("Missing {}", path.display()))?;
        ensure!(info.is_file() && info.len() > 0, "Check {}", path.display());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            ensure!(
                info.permissions().mode() & 0o111 != 0,
                "{} is not executable",
                path.display()
            );
        }
    }
    Ok(program)
}

fn stopped_job() -> Result<String> {
    let doc = system::definition().context("Cannot read the installed Capture service")?;
    ensure!(
        system::stopped(&doc)?,
        "Stop the service first with psf-capture service stop"
    );
    Ok(doc)
}

pub(super) fn run(data: &Path, from: &Path, apply: bool) -> Result<()> {
    let current = std::env::current_exe()?;
    let new = release(current.parent().context("Missing release folder")?)?;
    let old = release(&std::path::absolute(from)?)?;
    ensure!(
        new.canonicalize()? == current.canonicalize()?,
        "Run the staged psf-capture program"
    );
    ensure!(
        new.canonicalize()? != old.canonicalize()?,
        "Use a separate release folder"
    );
    let original = stopped_job()?;
    let (id, sign_in) = binding(&original)?;
    let updated = retarget(FORMAT, &original, &text(data)?, &text(&old)?, &text(&new)?)?;
    let _exclusive = watchdog::offline(data)?;
    let db = data.join(JOURNAL);
    Journal::check_service(&db, id)?;
    let file = Journal::inspect_checkpoint(&db)?
        .context("No shutdown checkpoint. Check the rig before updating")?;
    ensure!(
        idle(&file),
        "Finish recovery, stop motion and end the run before updating"
    );
    let session = &file.current;
    println!(
        "From  {}\nTo    {}\nData  {}\nStart {}\nLast seen  {}  clean shutdown",
        old.display(),
        new.display(),
        data.display(),
        if sign_in { "sign-in" } else { "boot" },
        crate::recovery::time(session.at_ms)
    );
    if !apply {
        println!("Preview only. Add --apply to switch releases");
        return Ok(());
    }
    switch(&original, &updated, stopped_job, system::replace)?;
    println!("Updated. Service stopped. Check the rig before starting");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::{Job, property_list, task, task_xml, unit};
    use std::cell::RefCell;

    const OLD: &str = "/opt/older & tested/psf-capture";
    const NEW: &str = "/opt/星 005/psf-capture";
    const DATA: &str = "/home/astronomer/100% & $rig";

    fn job(program: &str) -> Job {
        Job {
            program: program.into(),
            arguments: [
                "run",
                "--images",
                OLD,
                "--data-dir",
                DATA,
                "--service-journal=123456789abcdef0123456789abcdef0",
            ]
            .map(str::to_owned)
            .into(),
            folder: "/home/astronomer".into(),
            user: "test".into(),
            at_sign_in: true,
        }
    }

    fn disabled(program: &str) -> String {
        task(&job(program)).replace(
            "<Enabled>true</Enabled>\n    <Hidden>",
            "<Enabled>false</Enabled>\n    <Hidden>",
        )
    }

    #[test]
    fn only_the_registered_executable_changes_across_platforms() {
        let plist = |s| property_list("test", &job(s));
        let unit = |s| unit(&job(s));
        for (format, old, new) in [
            (Format::Unit, unit(OLD), unit(NEW)),
            (Format::Plist, plist(OLD), plist(NEW)),
            (Format::Task, disabled(OLD), disabled(NEW)),
        ] {
            let change =
                |doc: &str, data: &str, from: &str, to: &str| retarget(format, doc, data, from, to);
            let next = change(&old, DATA, OLD, NEW).unwrap();
            assert_eq!(next, new);
            assert_eq!(change(&next, DATA, NEW, OLD).unwrap(), old);
            assert!(change(&old, "/backup", OLD, NEW).is_err());
            assert!(change(&old, DATA, "/unknown", NEW).is_err());
            assert!(change(&old.repeat(2), DATA, OLD, NEW).is_err());
            assert!(change(&old.replace("service-journal", "not-bound"), DATA, OLD, NEW).is_err());
        }
    }

    #[test]
    fn launchd_accepts_only_the_same_release_directory_and_basename() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("Rig & release");
        let other = tmp.path().join("other");
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(&other).unwrap();
        let program = root.join("psf-capture");
        std::fs::write(&program, b"current").unwrap();
        let physical = program.canonicalize().unwrap();
        let physical = text(&physical).unwrap();
        #[cfg(unix)]
        let alias = {
            let alias = tmp.path().join("volume & alias");
            std::os::unix::fs::symlink(&root, &alias).unwrap();
            alias
        };
        #[cfg(windows)]
        let alias = other.join("..").join("Rig & release");
        let listed = text(&alias.join("psf-capture")).unwrap();
        let doc = property_list("test", &job(&listed));
        let updated = retarget(Format::Plist, &doc, DATA, &physical, NEW).unwrap();
        assert_eq!(updated, property_list("test", &job(NEW)));
        let doc = property_list("test", &job(&physical));
        assert_eq!(
            retarget(Format::Plist, &doc, DATA, &listed, NEW).unwrap(),
            updated
        );
        assert!(retarget(Format::Plist, &doc, "/other", &listed, NEW).is_err());
        let wrong = other.join("psf-capture");
        std::fs::hard_link(&program, &wrong).unwrap();
        for path in [
            wrong,
            root.join("regain-device"),
            tmp.path().join("missing/psf-capture"),
        ] {
            assert!(retarget(Format::Plist, &doc, DATA, &text(&path).unwrap(), NEW).is_err());
        }
    }

    #[test]
    fn keep_unicode_arguments_and_check_task_settings_separately_from_triggers() {
        let xml = disabled(NEW);
        assert!(task_disabled(&xml).unwrap());
        assert!(!task_disabled(&task(&job(OLD))).unwrap());
        let mut bytes = vec![0xff, 0xfe];
        bytes.extend(xml.encode_utf16().flat_map(u16::to_le_bytes));
        assert_eq!(task_xml(&bytes).unwrap(), xml.trim());
        assert_eq!(task_xml(xml.as_bytes()).unwrap(), xml.trim());
        bytes.pop();
        assert!(task_xml(&bytes).is_err());
    }

    #[test]
    fn scheduler_exports_keep_identity_even_with_optional_principal_fields_absent() {
        let exported = disabled(OLD)
            .replace("<RunLevel>LeastPrivilege</RunLevel>", "")
            .replace("<LogonType>InteractiveToken</LogonType>", "");
        assert!(same_task(&exported, &exported).unwrap());
        let next = retarget(Format::Task, &exported, DATA, OLD, NEW).unwrap();
        assert!(same_task(&next, &next).unwrap());
        assert!(!same_task(&exported, &next).unwrap());
        for altered in [
            next.replace("<UserId>test", "<UserId>other"),
            next.replace("PT1M", "PT5M"),
            next.replace("IgnoreNew", "Parallel"),
            next.replace("run ", "run --simulate "),
            next.replace("<Principal id=", "<Principal other="),
            next.replace(
                "</Principal>",
                "<RunLevel>HighestAvailable</RunLevel></Principal>",
            ),
            next.replace("<WorkingDirectory>", "<WorkingDirectory>C:"),
        ] {
            assert!(!same_task(&next, &altered).unwrap());
        }
    }

    #[test]
    fn rollback_is_checked_and_a_concurrent_edit_prevents_the_switch() {
        let old = disabled(OLD);
        let new = disabled(NEW);
        let saved = RefCell::new(old.clone());
        let read = || Ok(saved.borrow().clone());
        let write = |s: &str| {
            *saved.borrow_mut() = s.to_owned();
            Ok(())
        };
        switch(&old, &new, read, write).unwrap();
        assert_eq!(*saved.borrow(), new);
        assert!(switch(&old, &new, read, |_| panic!("changed meanwhile")).is_err());
        switch(&new, &old, read, write).unwrap();
        let wrong = |s: &str| {
            if s == new {
                write("bad import")
            } else {
                write(s)
            }
        };
        let error = switch(&old, &new, read, wrong).unwrap_err().to_string();
        assert!(error.contains("Restored"), "{error}");
        assert_eq!(*saved.borrow(), old);
        let error = switch(&old, &new, read, |_| bail!("write failed"))
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("unchanged") && error.contains("registration"),
            "{error}"
        );
        let writes = std::cell::Cell::new(0);
        let bad_write = |_: &str| {
            writes.set(writes.get() + 1);
            write("incomplete")?;
            bail!("private example")
        };
        let error = switch(&old, &new, read, bad_write).unwrap_err().to_string();
        assert!(
            error.contains("reinstall") && !error.contains("private"),
            "{error}"
        );
        assert_eq!(writes.get(), 2);
    }

    #[test]
    fn only_clean_idle_releases_can_be_switched() {
        use capture_types::{RecoveryPoint, RigCheckpoint};
        let sample = RigCheckpoint {
            version: 1,
            uptime_seconds: None,
            session: "test".into(),
            setup: "test".into(),
            first_seq: 1,
            started_ms: 10,
            through: 2,
            at_ms: 20,
            clean: true,
            devices: vec![],
            shutters: vec![],
            runs: vec![],
            plan: None,
        };
        let mut f = capture_store::CheckpointFile {
            interrupted_copy: None,
            starts_without_sample: 0,
            last_start: None,
            current: sample.clone(),
            pending: None,
            through: 2,
            unfinished: vec![],
            tasks: vec![],
            last_write: None,
            truncated: false,
        };
        assert!(idle(&f));
        f.interrupted_copy = Some(capture_types::CopyMark {
            issued: 7,
            at_ms: 100,
        });
        assert!(!idle(&f));
        f.interrupted_copy = None;
        f.starts_without_sample = 1;
        assert!(!idle(&f));
        f.starts_without_sample = 0;
        f.current.clean = false;
        assert!(!idle(&f));
        f.current.clean = true;
        f.truncated = true;
        assert!(!idle(&f));
        f.truncated = false;
        f.pending = Some(RecoveryPoint {
            previous: sample,
            restarts: 2,
            interrupted: vec![],
            tasks: vec![],
            last_write: None,
            interrupted_start: None,
            incomplete: false,
        });
        assert!(!idle(&f));
    }
}

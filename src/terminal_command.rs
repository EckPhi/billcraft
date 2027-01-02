//! Makes `billcraft` a command in the terminal, for the desktop app.
//!
//! macOS and Linux get a link to the app in a folder that terminals search. Updating the app in its
//! place keeps the link valid. Windows has its own window for this, which the app only opens.
use serde::Serialize;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Missing,
    /// The command starts this app.
    Ready,
    /// A link to something else, such as an app that was moved or deleted.
    Elsewhere,
    /// Something that is not a link. BillCraft never replaces it.
    Blocked,
}

/// What the window bar shows.
#[derive(Serialize)]
pub struct Status {
    pub system: &'static str,
    pub state: State,
    /// Whether the command is a link that BillCraft can remove again.
    pub removable: bool,
    /// Where the link is or would be. Empty on Windows.
    pub link: String,
    /// Where the link leads.
    pub target: Option<String>,
    /// The folder of this app, for the PATH of Windows.
    pub folder: String,
    /// Why the last change did not work.
    pub problem: Option<String>,
}

/// This app, also if it was started through the link. macOS names the link then.
pub fn program() -> std::io::Result<PathBuf> {
    let program = std::env::current_exe()?;
    // Windows has no link, and would answer with a path that people cannot use.
    if cfg!(windows) {
        return Ok(program);
    }
    program.canonicalize()
}

#[cfg(any(all(feature = "desktop", unix), test))]
fn link() -> PathBuf {
    if cfg!(target_os = "macos") {
        // Each terminal of macOS searches this folder, but it usually belongs to the administrator.
        return "/usr/local/bin/billcraft".into();
    }
    let home = std::env::var_os("HOME").unwrap_or_default();
    Path::new(&home).join(".local/bin/billcraft")
}

#[cfg(any(feature = "desktop", test))]
fn in_path(folder: &Path, path: &std::ffi::OsStr) -> bool {
    std::env::split_paths(path).any(|entry| {
        if cfg!(windows) {
            let plain = |path: &Path| {
                let text = path.to_string_lossy().to_lowercase();
                text.trim_end_matches('\\').to_owned()
            };
            return plain(&entry) == plain(folder);
        }
        entry == folder
    })
}

/// What is at the place of the link, and where a link leads.
#[cfg(any(all(feature = "desktop", unix), test))]
fn inspect(link: &Path, program: &Path) -> (State, Option<PathBuf>) {
    match std::fs::read_link(link) {
        Ok(target) => {
            let ready = link.canonicalize().is_ok_and(|end| end == program);
            let state = if ready {
                State::Ready
            } else {
                State::Elsewhere
            };
            (state, Some(target))
        }
        Err(_) if link.symlink_metadata().is_err() => (State::Missing, None),
        // The app itself can be in this folder.
        Err(_) if link == program => (State::Ready, None),
        Err(_) => (State::Blocked, None),
    }
}

#[cfg(feature = "desktop")]
pub fn status() -> std::io::Result<Status> {
    let program = program()?;
    let folder = program.parent().unwrap_or(&program);
    #[cfg(unix)]
    let (link, (mut state, target)) = {
        let link = link();
        let found = inspect(&link, &program);
        (link.display().to_string(), found)
    };
    #[cfg(windows)]
    let (link, mut state, target) = (String::new(), State::Missing, None::<PathBuf>);
    if state == State::Missing
        && std::env::var_os("PATH").is_some_and(|path| in_path(folder, &path))
    {
        state = State::Ready;
    }
    Ok(Status {
        system: std::env::consts::OS,
        state,
        removable: state == State::Ready && target.is_some(),
        link,
        target: target.map(|target| target.display().to_string()),
        folder: folder.display().to_string(),
        problem: None,
    })
}

#[cfg(all(feature = "desktop", unix))]
pub use unix::change;

#[cfg(unix)]
#[cfg(any(feature = "desktop", test))]
mod unix {
    use super::{inspect, State};
    use anyhow::{bail, Result};
    use std::io::ErrorKind;
    use std::path::Path;

    /// Adds or removes the command. On macOS, this can wait for the password of an administrator.
    #[cfg(feature = "desktop")]
    pub fn change(add: bool, language: &str) -> Result<()> {
        change_link(&super::link(), &super::program()?, add, language)
    }

    /// macOS runs a downloaded app from a temporary place until somebody moves it.
    fn is_temporary(program: &Path) -> bool {
        let path = program.to_string_lossy();
        path.starts_with("/Volumes/BillCraft") || path.contains("/AppTranslocation/")
    }

    pub(super) fn change_link(
        link: &Path,
        program: &Path,
        add: bool,
        language: &str,
    ) -> Result<()> {
        let (state, target) = inspect(link, program);
        if add {
            if cfg!(target_os = "macos") && is_temporary(program) {
                bail!("Move BillCraft to the Applications folder and open it there first.");
            }
            match state {
                State::Ready => return Ok(()),
                State::Blocked => bail!("There is another program at {}.", link.display()),
                State::Missing | State::Elsewhere => {}
            }
        } else if state != State::Ready || target.is_none() {
            return Ok(());
        }
        match write(link, program, add) {
            Err(error)
                if cfg!(target_os = "macos")
                    && matches!(
                        error.kind(),
                        ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem
                    ) =>
            {
                as_administrator(link, program, add, language)
            }
            Err(error) => bail!("{} could not be changed: {error}", link.display()),
            Ok(()) => Ok(()),
        }
    }

    fn write(link: &Path, program: &Path, add: bool) -> std::io::Result<()> {
        if let Some(folder) = link.parent().filter(|_| add) {
            std::fs::create_dir_all(folder)?;
        }
        match std::fs::remove_file(link) {
            Err(error) if error.kind() != ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        if add {
            std::os::unix::fs::symlink(program, link)?;
        }
        Ok(())
    }

    #[cfg(not(target_os = "macos"))]
    fn as_administrator(_: &Path, _: &Path, _: bool, _: &str) -> Result<()> {
        unreachable!("Only macOS needs an administrator")
    }

    #[cfg(target_os = "macos")]
    fn as_administrator(link: &Path, program: &Path, add: bool, language: &str) -> Result<()> {
        let prompt = if add {
            "BillCraft adds the command billcraft for the terminal."
        } else {
            "BillCraft removes the command billcraft from the terminal."
        };
        let prompt = crate::language::translate(language, prompt);
        let access = " with prompt (item 4 of argv) with administrator privileges";
        run_script(link, program, add, &prompt, access)
    }

    /// Lets macOS ask for the password and run one command with it. The paths are arguments, so they
    /// cannot become part of the command.
    #[cfg(target_os = "macos")]
    pub(super) fn run_script(
        link: &Path,
        program: &Path,
        add: bool,
        prompt: &str,
        access: &str,
    ) -> Result<()> {
        use crate::secrets::WithoutSecrets;
        // The place can have changed while the question was open.
        let command = if add {
            r#"if [ -e "$2" ] && [ ! -L "$2" ]; then echo "$2 exists" >&2; exit 1; fi
            /bin/mkdir -p "$(/usr/bin/dirname "$2")" && /bin/ln -sfn "$1" "$2""#
        } else {
            r#"[ ! -L "$2" ] || /bin/rm "$2""#
        };
        let run = format!(
            "do shell script \"/bin/sh -c \" & quoted form of (item 1 of argv) & \" sh \" \
             & quoted form of (item 2 of argv) & \" \" & quoted form of (item 3 of argv){access}"
        );
        let output = std::process::Command::new("/usr/bin/osascript")
            .without_secrets()
            .args(["-e", "on run argv", "-e", &run, "-e", "end run", command])
            .args([program, link])
            .arg(prompt)
            .output()?;
        let error = String::from_utf8_lossy(&output.stderr);
        // -128: the person chose Cancel.
        if output.status.success() || error.contains("(-128)") {
            return Ok(());
        }
        bail!("{} could not be changed: {}", link.display(), error.trim())
    }

    #[cfg(test)]
    mod tests {
        use super::is_temporary;
        use std::path::Path;

        #[test]
        fn an_app_in_a_disk_image_is_temporary() {
            let inside = "BillCraft.app/Contents/MacOS/billcraft";
            for (folder, temporary) in [
                ("/Volumes/BillCraft", true),
                ("/Volumes/BillCraft 1", true),
                ("/private/var/folders/x/T/AppTranslocation/1-2/d", true),
                ("/Volumes/Apps", false),
                ("/Applications", false),
            ] {
                let program = Path::new(folder).join(inside);
                assert_eq!(is_temporary(&program), temporary, "{folder}");
            }
        }
    }
}

/// Opens the window of Windows for the environment variables of the signed-in user.
#[cfg(all(feature = "desktop", windows))]
pub fn open_environment_variables() -> std::io::Result<()> {
    use crate::secrets::WithoutSecrets;
    std::process::Command::new("rundll32.exe")
        .without_secrets()
        .arg("sysdm.cpl,EditEnvironmentVariables")
        .spawn()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_folder_in_the_path() {
        let folders = if cfg!(windows) {
            [r"C:\Windows", r"c:\programs\billcraft\", r"C:\Programs"]
        } else {
            ["/usr/bin", "/opt/billcraft", "/opt"]
        };
        let path = std::env::join_paths(folders).unwrap();
        let app = if cfg!(windows) {
            r"C:\Programs\BillCraft"
        } else {
            "/opt/billcraft"
        };
        assert!(in_path(Path::new(app), &path));
        assert!(!in_path(&Path::new(app).join("bin"), &path));
    }

    #[cfg(unix)]
    mod links {
        use super::super::unix::change_link;
        use super::super::{inspect, link, State};
        use std::os::unix::fs::symlink;
        use std::path::PathBuf;

        struct Computer {
            _dir: tempfile::TempDir,
            program: PathBuf,
            link: PathBuf,
        }

        /// A folder for the command does not exist yet.
        fn computer() -> Computer {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().canonicalize().unwrap();
            let program = root.join("Bill's \"Craft\"").join("billcraft");
            std::fs::create_dir(program.parent().unwrap()).unwrap();
            std::fs::write(&program, "app").unwrap();
            Computer {
                _dir: dir,
                program,
                link: root.join("local/bin/billcraft"),
            }
        }

        impl Computer {
            fn state(&self) -> State {
                inspect(&self.link, &self.program).0
            }

            fn change(&self, add: bool) -> anyhow::Result<()> {
                change_link(&self.link, &self.program, add, "en")
            }
        }

        #[test]
        fn adds_and_removes_the_command() {
            let computer = computer();
            assert_eq!(computer.state(), State::Missing);
            computer.change(false).unwrap();
            computer.change(true).unwrap();
            computer.change(true).unwrap();
            assert_eq!(computer.state(), State::Ready);
            assert_eq!(std::fs::read_to_string(&computer.link).unwrap(), "app");
            // An update replaces the app.
            std::fs::remove_file(&computer.program).unwrap();
            std::fs::write(&computer.program, "new").unwrap();
            assert_eq!(computer.state(), State::Ready);
            computer.change(false).unwrap();
            assert_eq!(computer.state(), State::Missing);
            assert!(computer.program.exists());
        }

        #[test]
        fn repairs_a_link_to_an_app_that_was_moved() {
            let computer = computer();
            std::fs::create_dir_all(computer.link.parent().unwrap()).unwrap();
            symlink("/old/billcraft", &computer.link).unwrap();
            assert_eq!(computer.state(), State::Elsewhere);
            computer.change(false).unwrap();
            assert!(computer.link.is_symlink(), "only an own link is removed");
            computer.change(true).unwrap();
            assert_eq!(computer.state(), State::Ready);
        }

        #[test]
        fn never_replaces_or_removes_a_program() {
            let mut computer = computer();
            std::fs::create_dir_all(computer.link.parent().unwrap()).unwrap();
            std::fs::write(&computer.link, "other").unwrap();
            assert_eq!(computer.state(), State::Blocked);
            let error = computer.change(true).unwrap_err().to_string();
            assert!(error.starts_with("There is another program at /"));
            computer.change(false).unwrap();
            // The app itself is in the folder.
            computer.program.clone_from(&computer.link);
            assert_eq!(computer.state(), State::Ready);
            computer.change(true).unwrap();
            computer.change(false).unwrap();
            assert_eq!(std::fs::read_to_string(&computer.link).unwrap(), "other");
        }

        #[test]
        fn the_command_is_called_billcraft() {
            assert!(link().ends_with("bin/billcraft"));
        }

        /// The same script as with a password, but without asking for one.
        #[cfg(target_os = "macos")]
        #[test]
        fn the_script_for_administrators_works() {
            use super::super::unix::run_script;
            let computer = computer();
            let run = |add| run_script(&computer.link, &computer.program, add, "", "");
            run(true).unwrap();
            assert_eq!(computer.state(), State::Ready);
            run(true).unwrap();
            run(false).unwrap();
            assert_eq!(computer.state(), State::Missing);
            std::fs::write(&computer.link, "other").unwrap();
            assert!(run(true).is_err());
            run(false).unwrap();
            assert_eq!(std::fs::read_to_string(&computer.link).unwrap(), "other");
        }
    }
}

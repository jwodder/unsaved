use anyhow::Context;
use clap::Parser;
use futures_util::stream::{FuturesUnordered, StreamExt};
use ignore::{DirEntry, Error, WalkBuilder, WalkState};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process::{ExitCode, Output, Stdio};
use tokio::{process::Command, sync::mpsc};

/// Find Git repositories with uncommitted or unpushed changes
///
/// Visit <https://github.com/jwodder/unsaved> for more information.
#[derive(Clone, Debug, Eq, Parser, PartialEq)]
struct Arguments {
    /// Do not emit sigils or warnings
    #[arg(short, long)]
    quiet: bool,

    /// Also list repositories with untracked files
    #[arg(short, long)]
    untracked: bool,

    /// Directories to traverse; if not specified, the current directory will
    /// be traversed
    directory: Vec<PathBuf>,
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            for cause in e.chain() {
                if let Some(ioerr) = cause.downcast_ref::<std::io::Error>()
                    && ioerr.kind() == ErrorKind::BrokenPipe
                {
                    return ExitCode::SUCCESS;
                }
            }
            let _ = writeln!(std::io::stderr(), "unsaved: {e:?}");
            ExitCode::FAILURE
        }
    }
}

#[tokio::main]
async fn run() -> anyhow::Result<()> {
    let args = Arguments::parse();
    let dirs = if args.directory.is_empty() {
        vec![PathBuf::from(".")]
    } else {
        args.directory
    };
    let (path_sender, mut path_receiver) = mpsc::unbounded_channel::<Result<PathBuf, Error>>();
    tokio::task::spawn_blocking(move || {
        WalkBuilder::from_iter(dirs)
            .follow_links(true)
            .hidden(false)
            .require_git(true)
            .build_parallel()
            .run(|| {
                Box::new(|r: Result<DirEntry, Error>| match r {
                    Ok(entry) => {
                        if entry.file_type().is_some_and(|ft| ft.is_dir()) {
                            let path = entry.into_path();
                            if path.join(".git").is_dir() {
                                if path_sender.send(Ok(path)).is_err() {
                                    return WalkState::Quit;
                                }
                            } else if is_git_dir(&path) {
                                return WalkState::Skip;
                            }
                        }
                        WalkState::Continue
                    }
                    Err(e) => {
                        if path_sender.send(Err(e)).is_err() {
                            WalkState::Quit
                        } else {
                            WalkState::Continue
                        }
                    }
                })
            });
    });

    let (status_sender, mut status_receiver) =
        mpsc::unbounded_channel::<anyhow::Result<GitStatus>>();
    tokio::spawn(async move {
        let mut gitfuts = FuturesUnordered::new();
        loop {
            tokio::select! {
                Some(r) = path_receiver.recv() => {
                    match r {
                        Ok(path) => gitfuts.push(check_status(path, args.untracked)),
                        Err(e) => {
                            let _ = status_sender.send(Err(e).context("error traversing file tree"));
                        }
                    }
                }
                Some(r) = gitfuts.next() => {
                    let _ = status_sender.send(r);
                }
                else => break,
            }
        }
    });

    let mut out = anstream::stdout().lock();
    let mut err = anstream::stderr().lock();
    while let Some(r) = status_receiver.recv().await {
        match r {
            Ok(status) => {
                if status.is_unsaved() {
                    if args.quiet {
                        writeln!(&mut out, "{}", status.path.display())
                            .context("error writing to stdout")?;
                    } else {
                        status
                            .show(&mut out, args.untracked)
                            .context("error writing to stdout")?;
                    }
                }
            }
            Err(e) => {
                if !args.quiet {
                    let _ = writeln!(&mut err, "\x1b[33m[WARN] {e:#}\x1b[m");
                }
            }
        }
    }
    Ok(())
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct GitStatus {
    path: PathBuf,
    dirty: bool,
    untracked: bool,
    ahead: bool,
}

impl GitStatus {
    fn is_unsaved(&self) -> bool {
        self.dirty || self.untracked || self.ahead
    }

    fn show<W: Write>(&self, mut w: W, untracked: bool) -> Result<(), std::io::Error> {
        if self.dirty {
            write!(w, "\x1b[31m*\x1b[m")?;
        } else {
            write!(w, " ")?;
        }
        if untracked {
            if self.untracked {
                write!(w, "\x1b[31m+\x1b[m")?;
            } else {
                write!(w, " ")?;
            }
        }
        if self.ahead {
            write!(w, "\x1b[32m+\x1b[m")?;
        } else {
            write!(w, " ")?;
        }
        writeln!(w, " {}", self.path.display())?;
        Ok(())
    }
}

async fn check_status(p: PathBuf, untracked: bool) -> anyhow::Result<GitStatus> {
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(&p)
        .arg("status")
        .arg("--porcelain=v2")
        .arg("--branch")
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    if !untracked {
        cmd.arg("-uno");
    }
    match cmd.output().await {
        Ok(Output { status, stdout, .. }) => {
            if !status.success() {
                return Err(anyhow::Error::msg(format!(
                    "`git status` on {} exited unsuccessfully: {status}",
                    p.display()
                )));
            }
            let mut dirty = false;
            let mut untracked = false;
            let mut ahead = false;
            for line in String::from_utf8_lossy_owned(stdout).trim().lines() {
                if let Some(s) = line.strip_prefix("# branch.ab ") {
                    let Some(a) = s
                        .split_ascii_whitespace()
                        .next()
                        .and_then(|w| w.parse::<i64>().ok())
                    else {
                        anyhow::bail!(format!(
                            "failed to parse branch.ab status line for {}",
                            p.display()
                        ));
                    };
                    ahead = a > 0;
                } else if line.starts_with('?') {
                    untracked = true;
                } else if !line.starts_with('#') {
                    dirty = true;
                }
            }
            Ok(GitStatus {
                path: p,
                ahead,
                untracked,
                dirty,
            })
        }
        Err(e) => Err(e).context(format!("failed to run `git status` on {}", p.display())),
    }
}

fn is_git_dir(p: &Path) -> bool {
    match p.extension() {
        Some(ext) => ext.eq_ignore_ascii_case("git"),
        None => p
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case(".git")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    #[rstest]
    #[case(".git", true)]
    #[case("foo/.git", true)]
    #[case("foo/git", false)]
    #[case("git", false)]
    #[case("foo.git", true)]
    #[case("foo/bar.git", true)]
    #[case(".GIT", true)]
    #[case("FOO/.GIT", true)]
    #[case("FOO/GIT", false)]
    #[case("GIT", false)]
    #[case("FOO.GIT", true)]
    #[case("FOO/BAR.GIT", true)]
    fn test_is_git_dir(#[case] p: &str, #[case] r: bool) {
        assert_eq!(is_git_dir(Path::new(p)), r);
    }
}

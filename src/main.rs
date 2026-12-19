use anyhow::Context;
use clap::Parser;
use futures_util::stream::{FuturesUnordered, StreamExt};
use ignore::{DirEntry, Error, WalkBuilder, WalkState};
use std::fmt;
use std::io::{ErrorKind, Write, stderr, stdout};
use std::path::{Path, PathBuf};
use std::process::{ExitCode, Output, Stdio};
use tokio::{process::Command, sync::mpsc};

#[derive(Clone, Debug, Eq, Parser, PartialEq)]
struct Arguments {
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
            let _ = writeln!(stderr(), "unsaved: {e:?}");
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
                        Ok(path) => gitfuts.push(check_status(path)),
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

    let mut out = stdout();
    let mut err = stderr();
    while let Some(r) = status_receiver.recv().await {
        match r {
            Ok(status) => {
                if status.is_unsaved() {
                    writeln!(&mut out, "{status}")?;
                }
            }
            Err(e) => {
                let _ = writeln!(&mut err, "\x1b[33m[WARN] {e:#}\x1b[m");
            }
        }
    }
    Ok(())
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct GitStatus {
    path: PathBuf,
    dirty: bool,
    ahead: bool,
}

impl GitStatus {
    fn is_unsaved(&self) -> bool {
        self.dirty || self.ahead
    }
}

impl fmt::Display for GitStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.dirty {
            write!(f, "\x1b[31m*\x1b[m")?;
        } else {
            write!(f, " ")?;
        }
        if self.ahead {
            write!(f, "\x1b[32m+\x1b[m")?;
        } else {
            write!(f, " ")?;
        }
        write!(f, " {}", self.path.display())?;
        Ok(())
    }
}

async fn check_status(p: PathBuf) -> anyhow::Result<GitStatus> {
    match Command::new("git")
        .arg("-C")
        .arg(&p)
        .arg("status")
        .arg("--porcelain=v2")
        .arg("--branch")
        .arg("-uno")
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .await
    {
        Ok(Output { status, stdout, .. }) => {
            if !status.success() {
                return Err(anyhow::Error::msg(format!(
                    "`git status` on {} exited unsuccessfully: {status}",
                    p.display()
                )));
            }
            let s = String::from_utf8_lossy_owned(stdout);
            let mut dirty = false;
            let mut ahead = false;
            for line in s.trim().lines() {
                if line.starts_with("# branch.ab ") {
                    let Some(a) = line
                        .trim_prefix("# branch.ab ")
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
                } else if !line.starts_with(['#', '?']) {
                    dirty = true;
                    break;
                }
            }
            Ok(GitStatus {
                path: p,
                ahead,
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

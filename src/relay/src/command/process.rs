use std::{collections::BTreeMap, path::PathBuf, process::Stdio, time::Duration};

use anyhow::{Context, Result};
use tokio::{
    io::AsyncWriteExt,
    process::{ChildStdin, Command},
};

use super::artifact::Capture;

#[cfg(windows)]
mod windows;

pub(super) struct Process {
    project: PathBuf,
    timeout: Duration,
}

impl Process {
    pub(super) fn new(project: PathBuf, timeout: Duration) -> Self {
        Self { project, timeout }
    }

    pub(super) async fn execute(
        &self,
        program: PathBuf,
        args: &[String],
        environment: BTreeMap<String, String>,
        input: &[u8],
        artifact: &mut tokio::fs::File,
        output_settings: (usize, bool),
    ) -> Result<(i32, bool, Capture)> {
        let mut command = Command::new(program);
        command
            .args(args)
            .current_dir(&self.project)
            .env_clear()
            .envs(std::env::vars_os().filter(|(key, _)| {
                [
                    "PATH",
                    "HOME",
                    "SystemRoot",
                    "WINDIR",
                    "LANG",
                    "TMP",
                    "TEMP",
                    "TMPDIR",
                    "LC_ALL",
                    "USERPROFILE",
                    "SystemDrive",
                    "PATHEXT",
                    "APPDATA",
                    "LOCALAPPDATA",
                    "MSYSTEM",
                    "MSYS2_ARG_CONV_EXCL",
                ]
                .iter()
                .any(|allowed| key.eq_ignore_ascii_case(allowed))
            }))
            .envs(environment)
            .stdin(if input.is_empty() {
                Stdio::null()
            } else {
                Stdio::piped()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        command.process_group(0);
        #[cfg(windows)]
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_SUSPENDED);
        let mut child = command.spawn()?;
        let mut group = ProcessGroup::attach(&child)?;
        let mut stdout = child.stdout.take().context("stdout unavailable")?;
        let mut stderr = child.stderr.take().context("stderr unavailable")?;
        let stdin = child.stdin.take();
        let mut output = Capture::default();
        let deadline = tokio::time::Instant::now() + self.timeout;
        let result = tokio::time::timeout_at(deadline, async {
            tokio::try_join!(
                write_stdin(stdin, input),
                output.drain(&mut stdout, &mut stderr, artifact, output_settings),
            )?;
            child.wait().await
        })
        .await;
        let (exit_code, failure) = match result {
            Ok(Ok(status)) => (status.code().unwrap_or(-1), false),
            Ok(Err(error)) => return Err(error.into()),
            Err(_) => {
                group.kill();
                let _ = child.kill().await;
                let _ = tokio::time::timeout(
                    std::time::Duration::from_secs(1),
                    output.drain(&mut stdout, &mut stderr, artifact, output_settings),
                )
                .await;
                (-1, true)
            }
        };
        group.kill();
        Ok((exit_code, failure, output))
    }
}

async fn write_stdin(stdin: Option<ChildStdin>, input: &[u8]) -> std::io::Result<()> {
    let Some(mut stdin) = stdin else {
        return Ok(());
    };
    // Closing the pipe after the write provides EOF to commands reading a manifest.
    match stdin.write_all(input).await {
        Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
        result => result,
    }
}

struct ProcessGroup {
    #[cfg(unix)]
    pid: Option<u32>,
    #[cfg(windows)]
    job: Option<std::os::windows::io::OwnedHandle>,
}

impl ProcessGroup {
    fn attach(child: &tokio::process::Child) -> Result<Self> {
        Ok(Self {
            #[cfg(unix)]
            pid: child.id(),
            #[cfg(windows)]
            job: Some(windows::attach(child)?),
        })
    }

    fn kill(&mut self) {
        #[cfg(unix)]
        if let Some(pid) = self.pid.take() {
            use nix::{
                sys::signal::{killpg, Signal},
                unistd::Pid,
            };
            let _ = killpg(Pid::from_raw(pid as i32), Signal::SIGKILL);
        }
        #[cfg(windows)]
        drop(self.job.take());
    }
}

impl Drop for ProcessGroup {
    fn drop(&mut self) {
        self.kill();
    }
}

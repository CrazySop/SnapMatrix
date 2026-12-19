use std::io::{self, BufRead, BufReader, Write};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{mpsc, Mutex};
use std::time::Duration;

use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::Value;
use snap_types::SnapError;

use crate::package::error;

// Child scopes isolate per-request variables. Only the final hashtable is
// protocol data, never arbitrary output from COM property setters.
const LOOP: &str = r#"
$ErrorActionPreference = 'Stop'
[Console]::InputEncoding = [Text.UTF8Encoding]::new($false)
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
while ($null -ne ($line = [Console]::In.ReadLine())) {
    $script:mutationStarted = $false
    try {
        $source = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($line))
        $result = & ([ScriptBlock]::Create($source)) | Select-Object -Last 1
        $reply = @{ok = $true}
        if ($result -is [hashtable]) { $reply.result = $result }
    } catch {
        $reply = @{ok = $false; err = $_.Exception.Message; uncertain = $script:mutationStarted}
    }
    [Console]::WriteLine((ConvertTo-Json -InputObject $reply -Compress -Depth 5))
    $result = $null
    $Error.Clear()
}
"#;

type Request = (String, mpsc::Sender<io::Result<String>>);

struct ComWorker {
    child: Child,
    sender: mpsc::Sender<Request>,
}

impl ComWorker {
    fn start() -> Result<Self, SnapError> {
        let root = std::env::var_os("SystemRoot").ok_or_else(|| error("SystemRoot missing"))?;
        let mut child =
            Command::new(Path::new(&root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe"))
                .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", LOOP])
                .creation_flags(0x08000000)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .map_err(error)?;
        let mut input = child.stdin.take().expect("piped stdin");
        let mut output = BufReader::new(child.stdout.take().expect("piped stdout"));
        let (sender, receiver) = mpsc::channel::<Request>();
        std::thread::spawn(move || {
            // Dropping stdin on idle sends EOF only to our PowerShell process.
            while let Ok((line, tx)) = receiver.recv_timeout(Duration::from_secs(30)) {
                let response = (|| {
                    writeln!(input, "{line}")?;
                    input.flush()?;
                    let mut reply = String::new();
                    if output.read_line(&mut reply)? == 0 {
                        return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
                    }
                    Ok(reply)
                })();
                let failed = response.is_err();
                if tx.send(response).is_err() || failed {
                    break;
                }
            }
        });
        Ok(Self { child, sender })
    }
}

impl Drop for ComWorker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

static WORKER: Mutex<Option<ComWorker>> = Mutex::new(None);

/// An error after queue acceptance is ambiguous, unless the worker explicitly
/// reported that it had not started mutating the document.
pub(crate) fn request(script: &str, uncertain: &mut bool) -> Result<Value, SnapError> {
    let mut worker = WORKER.lock().map_err(error)?;
    exchange(&mut worker, script, uncertain)
}

fn exchange(
    worker: &mut Option<ComWorker>,
    script: &str,
    uncertain: &mut bool,
) -> Result<Value, SnapError> {
    *uncertain = false;
    let (tx, rx) = mpsc::channel();
    let mut request = (STANDARD.encode(script), tx);
    for attempt in 0..=1 {
        if worker.is_none() {
            *worker = Some(ComWorker::start()?);
        }
        match worker.as_ref().unwrap().sender.send(request) {
            Ok(()) => break,
            Err(e) => {
                // The idle I/O thread has already stopped. Nothing was sent.
                *worker = None;
                if attempt == 1 {
                    return Err(error("COM worker unavailable before send"));
                }
                request = e.0;
            }
        }
    }
    *uncertain = true;
    let line = match rx.recv_timeout(Duration::from_secs(30)) {
        Ok(Ok(line)) => line,
        _ => {
            *worker = None;
            return Err(error(
                "Office reply lost or timed out; reconcile operation before retrying",
            ));
        }
    };
    let mut reply: Value = serde_json::from_str(&line).map_err(error)?;
    match reply["ok"].as_bool() {
        Some(true) => Ok(reply["result"].take()),
        Some(false) => {
            *uncertain = reply["uncertain"].as_bool().unwrap_or(true);
            Err(error(reply["err"].as_str().unwrap_or("COM request failed")))
        }
        None => Err(error("Invalid COM worker reply; reconcile operation")),
    }
}

// Non-Office test probes can safely restart the worker after intentionally
// exiting the shell. Actual insertions always use request() exactly once.
#[cfg(test)]
pub(crate) fn execute(script: &str) -> Result<(), SnapError> {
    let mut uncertain = false;
    match request(script, &mut uncertain) {
        Err(_) if uncertain => request(script, &mut false).map(|_| ()),
        result => result.map(|_| ()),
    }
}

#[cfg(test)]
#[test]
fn lost_reply_after_side_effect_is_never_resent() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("insertions.txt");
    let path = marker.to_str().unwrap().replace('\'', "''");
    let source = format!(
        "$script:mutationStarted = $true\n[IO.File]::AppendAllText('{path}', 'insert')\n[Environment]::Exit(0)"
    );
    let mut worker = None;
    let mut uncertain = false;
    let err = exchange(&mut worker, &source, &mut uncertain).unwrap_err();
    assert!(uncertain && err.to_string().contains("reconcile"));
    assert!(worker.is_none());
    assert_eq!(std::fs::read_to_string(marker).unwrap(), "insert");
}

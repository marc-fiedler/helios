//! The runner both CLI providers share (docs/PROVIDERS.md §2.5): a throwaway working directory, a
//! cleared environment, JSONL parsing, a stderr tail, graceful termination of the whole process
//! group and a per-provider concurrency limit.

use std::collections::BTreeMap;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{Semaphore, mpsc};
use tokio_util::sync::CancellationToken;

use super::types::*;

/// Between SIGTERM and SIGKILL.
const KILL_GRACE: Duration = Duration::from_secs(5);
const STDERR_TAIL: usize = 2_000;
/// Variables of the host a CLI needs to run and to find its own login.
const INHERITED: [&str; 5] = ["PATH", "HOME", "USER", "LANG", "TMPDIR"];

/// Turns the lines of one CLI's output into events.
pub trait LineParser: Send + 'static {
    fn line(&mut self, value: &Value) -> Result<Vec<ChatEvent>, ProviderError>;
    /// The process ended successfully; fail if the output was incomplete.
    fn finish(&mut self) -> Result<Vec<ChatEvent>, ProviderError>;
}

/// A scratch directory removed when dropped.
pub struct Scratch {
    path: PathBuf,
}

impl Scratch {
    pub fn create(root: &Path) -> Result<Self, ProviderError> {
        let path = root.join(uuid::Uuid::new_v4().simple().to_string());
        let io = |e: std::io::Error| ProviderError::new(ProviderErrorKind::Server, format!("scratch directory: {e}"));
        std::fs::create_dir_all(path.join("work")).map_err(io)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            // It may hold MCP credentials.
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).map_err(io)?;
        }
        Ok(Self { path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Where the CLI runs: empty, separate from the files Helios hands it.
    pub fn work(&self) -> PathBuf {
        self.path.join("work")
    }

    pub fn write(&self, name: &str, content: &str) -> Result<PathBuf, ProviderError> {
        let path = self.path.join(name);
        std::fs::write(&path, content)
            .map_err(|e| ProviderError::new(ProviderErrorKind::Server, format!("scratch file: {e}")))?;
        Ok(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// One invocation.
pub struct Invocation {
    pub binary: String,
    pub args: Vec<String>,
    /// Added to the inherited allowlist: the provider's own credentials, MCP secrets.
    pub env: BTreeMap<String, String>,
    pub stdin: String,
    pub scratch: Scratch,
}

/// The environment a CLI gets. Nothing of Helios's own configuration is passed on.
pub fn environment(
    extra: &BTreeMap<String, String>,
    host: impl Fn(&str) -> Option<String>,
) -> BTreeMap<String, String> {
    let mut env: BTreeMap<String, String> =
        INHERITED.iter().filter_map(|name| Some((name.to_string(), host(name)?))).collect();
    env.extend(extra.clone());
    env
}

fn command(binary: &str, env: &BTreeMap<String, String>) -> Command {
    let mut command = Command::new(binary);
    command.env_clear().envs(environment(env, |name| std::env::var(name).ok())).kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    command
}

fn spawn_error(binary: &str, error: std::io::Error) -> ProviderError {
    let hint = if error.kind() == std::io::ErrorKind::NotFound {
        " (set the provider's binary to the CLI's path)"
    } else {
        ""
    };
    ProviderError::new(ProviderErrorKind::NotFound, format!("cannot run {binary:?}: {error}{hint}"))
}

/// `<binary> --version`, first line.
pub async fn version(binary: &str) -> Result<String, ProviderError> {
    let mut command = command(binary, &BTreeMap::new());
    command.arg("--version").stdin(Stdio::null()).stderr(Stdio::null()).stdout(Stdio::piped());
    let output = tokio::time::timeout(Duration::from_secs(20), command.output())
        .await
        .map_err(|_| ProviderError::new(ProviderErrorKind::Server, "--version timed out"))?
        .map_err(|e| spawn_error(binary, e))?;
    Ok(String::from_utf8_lossy(&output.stdout).lines().next().unwrap_or_default().trim().to_string())
}

/// Ask a CLI something outside a model call: write `requests` as JSON lines and return the first
/// output line `wanted` accepts. Input stays open until then; the process group is ended after.
pub async fn ask(
    binary: &str,
    args: &[&str],
    env: &BTreeMap<String, String>,
    scratch: &Scratch,
    requests: &[Value],
    wanted: impl Fn(&Value) -> bool,
) -> Result<Value, ProviderError> {
    let fail = |what: &str| ProviderError::new(ProviderErrorKind::Server, format!("{binary}: {what}"));
    let mut command = command(binary, env);
    command.args(args).current_dir(scratch.work()).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    let mut child = command.spawn().map_err(|e| spawn_error(binary, e))?;
    let mut input = child.stdin.take().ok_or_else(|| fail("no input pipe"))?;
    let mut lines = BufReader::new(child.stdout.take().ok_or_else(|| fail("no output pipe"))?).lines();
    let exchange = async {
        for request in requests {
            input.write_all(format!("{request}\n").as_bytes()).await.map_err(|e| fail(&e.to_string()))?;
        }
        while let Ok(Some(line)) = lines.next_line().await {
            if let Ok(message) = serde_json::from_str::<Value>(&line)
                && wanted(&message)
            {
                return Ok(message);
            }
        }
        Err(fail("no answer"))
    };
    let answer = tokio::time::timeout(Duration::from_secs(30), exchange).await.map_err(|_| fail("timed out"));
    drop(input);
    terminate(&mut child).await;
    answer?
}

/// Signal the CLI and everything it started.
#[cfg(unix)]
fn signal(child: &Child, signal: i32) {
    if let Some(pid) = child.id().and_then(|p| i32::try_from(p).ok()) {
        // SAFETY: signalling the process group this function's caller created.
        unsafe {
            libc::kill(-pid, signal);
        }
    }
}

async fn terminate(child: &mut Child) {
    #[cfg(unix)]
    signal(child, libc::SIGTERM);
    if tokio::time::timeout(KILL_GRACE, child.wait()).await.is_err() {
        #[cfg(unix)]
        signal(child, libc::SIGKILL);
        let _ = child.kill().await;
    }
}

/// Replace the values of `env` in text that may be shown or logged.
fn redact(text: String, env: &BTreeMap<String, String>) -> String {
    env.values().filter(|v| v.len() >= 6).fold(text, |text, v| text.replace(v.as_str(), "«redacted»"))
}

/// Run the invocation and stream its events. Dropping the stream or cancelling terminates the CLI.
pub fn run(
    invocation: Invocation,
    mut parser: impl LineParser,
    limit: Arc<Semaphore>,
    cli_version: String,
    cancel: CancellationToken,
) -> ChatStream {
    let (sender, mut receiver) = mpsc::channel::<Result<ChatEvent, ProviderError>>(64);
    tokio::spawn(async move {
        let _permit = tokio::select! {
            _ = cancel.cancelled() => {
                let _ = sender.send(Err(ProviderError::cancelled())).await;
                return;
            }
            _ = sender.closed() => return,
            permit = limit.acquire_owned() => permit,
        };
        let _ = sender.send(Ok(ChatEvent::CliVersion(cli_version))).await;
        if let Err(e) = drive(invocation, &mut parser, &sender, &cancel).await {
            let _ = sender.send(Err(e)).await;
        }
    });
    Box::pin(async_stream::stream! {
        while let Some(event) = receiver.recv().await {
            yield event;
        }
    })
}

async fn drive(
    invocation: Invocation,
    parser: &mut impl LineParser,
    sender: &mpsc::Sender<Result<ChatEvent, ProviderError>>,
    cancel: &CancellationToken,
) -> Result<(), ProviderError> {
    let Invocation { binary, args, env, stdin, scratch } = invocation;
    let mut command = command(&binary, &env);
    command.args(&args).current_dir(scratch.work()).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|e| spawn_error(&binary, e))?;

    let mut input = child.stdin.take();
    let writer = tokio::spawn(async move {
        if let Some(input) = &mut input {
            let _ = input.write_all(stdin.as_bytes()).await;
            let _ = input.shutdown().await;
        }
    });
    let mut errors = child.stderr.take();
    let stderr = tokio::spawn(async move {
        let mut tail: VecDeque<u8> = VecDeque::new();
        let mut buffer = [0u8; 4096];
        if let Some(errors) = &mut errors {
            while let Ok(n) = errors.read(&mut buffer).await {
                if n == 0 {
                    break;
                }
                tail.extend(&buffer[..n]);
                while tail.len() > STDERR_TAIL {
                    tail.pop_front();
                }
            }
        }
        String::from_utf8_lossy(&tail.into_iter().collect::<Vec<_>>()).trim().to_string()
    });
    let output = child.stdout.take().ok_or_else(|| ProviderError::protocol("no output pipe"))?;
    let mut lines = BufReader::new(output).lines();

    let result = loop {
        let line = tokio::select! {
            _ = cancel.cancelled() => break Err(ProviderError::cancelled()),
            // The consumer dropped the stream.
            _ = sender.closed() => break Err(ProviderError::cancelled()),
            line = lines.next_line() => line,
        };
        let line = match line {
            Ok(Some(line)) => line,
            Ok(None) => break Ok(()),
            Err(e) => break Err(ProviderError::protocol(format!("reading the CLI output failed: {e}"))),
        };
        // CLIs print the odd human-readable line between events.
        let Ok(value) = serde_json::from_str::<Value>(&line) else { continue };
        match parser.line(&value) {
            Ok(events) => {
                for event in events {
                    let _ = sender.send(Ok(event)).await;
                }
            }
            Err(e) => break Err(ProviderError::new(e.kind, redact(e.message, &env))),
        }
    };
    writer.abort();
    if let Err(e) = result {
        terminate(&mut child).await;
        return Err(e);
    }
    let status = tokio::select! {
        _ = cancel.cancelled() => {
            terminate(&mut child).await;
            return Err(ProviderError::cancelled());
        }
        status = child.wait() => status.map_err(|e| ProviderError::protocol(e.to_string()))?,
    };
    let failure = |what: String| async {
        let tail = redact(stderr.await.unwrap_or_default(), &env);
        let detail = if tail.is_empty() { what } else { format!("{what}: {tail}") };
        ProviderError::new(ProviderErrorKind::Server, detail)
    };
    if !status.success() {
        return Err(failure(format!("{binary} ended with {status}")).await);
    }
    match parser.finish() {
        Ok(events) => {
            for event in events {
                let _ = sender.send(Ok(event)).await;
            }
            Ok(())
        }
        Err(e) => Err(failure(e.message).await),
    }
}

/// A conversation as the single prompt a CLI takes. Returns `(system, prompt)`.
pub fn render_prompt(messages: &[Message]) -> (String, String) {
    let system: Vec<String> =
        messages.iter().filter(|m| matches!(m.role, Role::System | Role::Developer)).map(Message::plain_text).collect();
    let turns: Vec<&Message> = messages.iter().filter(|m| !matches!(m.role, Role::System | Role::Developer)).collect();
    let prompt = match turns.as_slice() {
        [only] if only.role == Role::User => only.plain_text(),
        _ => {
            let mut text = String::from("The conversation so far:\n");
            for m in &turns {
                let mut body = m.plain_text();
                for call in &m.tool_calls {
                    body.push_str(&format!("\n(called tool {} with {})", call.function.name, call.function.arguments));
                }
                text.push_str(&format!("\n[{}]\n{body}\n", m.role.as_str()));
            }
            text.push_str("\nReply to the conversation as the assistant.");
            text
        }
    };
    (system.join("\n\n"), prompt)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_environment_never_contains_helios_settings() {
        let host = |name: &str| match name {
            "PATH" => Some("/bin".to_string()),
            "HOME" => Some("/home/x".to_string()),
            other => Some(format!("host-{other}")),
        };
        let env = environment(&BTreeMap::from([("ANTHROPIC_API_KEY".into(), "k".into())]), host);
        assert_eq!(env["PATH"], "/bin");
        assert_eq!(env["ANTHROPIC_API_KEY"], "k");
        assert!(env.keys().all(|k| !k.starts_with("HELIOS_") && k != "RUST_LOG"));
        assert_eq!(env.len(), 6);
    }

    #[test]
    fn prompts_are_rendered_from_the_conversation() {
        let (system, prompt) = render_prompt(&[Message::system("s"), Message::user("q")]);
        assert_eq!((system.as_str(), prompt.as_str()), ("s", "q"));
        let (_, prompt) = render_prompt(&[Message::user("q1"), Message::assistant("a1"), Message::user("q2")]);
        assert!(prompt.contains("[user]\nq1") && prompt.contains("[assistant]\na1") && prompt.contains("[user]\nq2"));
    }

    struct Echo(Vec<String>);

    impl LineParser for Echo {
        fn line(&mut self, value: &Value) -> Result<Vec<ChatEvent>, ProviderError> {
            let text = value["t"].as_str().unwrap_or_default().to_string();
            self.0.push(text.clone());
            Ok(vec![ChatEvent::TextDelta(text)])
        }

        fn finish(&mut self) -> Result<Vec<ChatEvent>, ProviderError> {
            Ok(vec![ChatEvent::Done { finish_reason: FinishReason::Stop }])
        }
    }

    fn shell(script: &str, root: &Path) -> Invocation {
        Invocation {
            binary: "/bin/sh".into(),
            args: vec!["-c".into(), script.into()],
            env: BTreeMap::from([("CLI_SECRET".into(), "secret-value-123".into())]),
            stdin: "from stdin".into(),
            scratch: Scratch::create(root).unwrap(),
        }
    }

    fn root() -> PathBuf {
        std::env::temp_dir().join(format!("helios-cli-test-{}", uuid::Uuid::new_v4().simple()))
    }

    async fn collect_all(stream: ChatStream) -> Vec<Result<ChatEvent, ProviderError>> {
        futures::StreamExt::collect(stream).await
    }

    fn start(invocation: Invocation, cancel: CancellationToken) -> ChatStream {
        run(invocation, Echo(Vec::new()), Arc::new(Semaphore::new(1)), "v".into(), cancel)
    }

    #[tokio::test]
    async fn output_is_parsed_and_the_scratch_directory_removed() {
        let root = root();
        let script = r#"read line; echo "noise"; echo "{\"t\":\"$line\"}""#;
        let events = collect_all(start(shell(script, &root), CancellationToken::new())).await;
        assert_eq!(events[0].as_ref().unwrap(), &ChatEvent::CliVersion("v".into()));
        assert_eq!(events[1].as_ref().unwrap(), &ChatEvent::TextDelta("from stdin".into()));
        assert!(matches!(events[2], Ok(ChatEvent::Done { .. })));
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0, "scratch removed");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn failures_report_a_redacted_stderr_tail() {
        let root = root();
        let script = "echo \"bad token $CLI_SECRET\" >&2; exit 3";
        let events = collect_all(start(shell(script, &root), CancellationToken::new())).await;
        let error = events.last().unwrap().as_ref().unwrap_err();
        assert!(error.message.contains("bad token «redacted»"), "{error}");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn cancellation_kills_the_child_and_its_children() {
        let root = root();
        std::fs::create_dir_all(&root).unwrap();
        let marker = root.join("survived");
        // A grandchild that would write the marker if it were left running.
        let script = format!("(sleep 2; touch {}) & echo '{{\"t\":\"up\"}}'; sleep 30", marker.display());
        let cancel = CancellationToken::new();
        let mut stream = start(shell(&script, &root), cancel.clone());
        use futures::StreamExt;
        while let Some(event) = stream.next().await {
            if matches!(event, Ok(ChatEvent::TextDelta(_))) {
                cancel.cancel();
            }
            if let Err(e) = event {
                assert_eq!(e.kind, ProviderErrorKind::Cancelled);
            }
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert!(!marker.exists(), "the process group survived");
        std::fs::remove_dir_all(root).unwrap();
    }
}

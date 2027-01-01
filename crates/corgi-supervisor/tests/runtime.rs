//! This test is also the executable core starts. It uses the same hidden
//! subcommands as corgi and a tiny file-backed Store with crash points.

#[cfg(not(unix))]
fn main() {}

#[cfg(unix)]
fn main() -> anyhow::Result<()> {
    unix::run()
}

#[cfg(unix)]
mod unix {
    use anyhow::{Context, Result, bail, ensure};
    use clap::{Parser, Subcommand};
    use corgi_supervisor::{FakeRunnerArgs, SupervisorArgs, call};
    use corgi_tasks::*;
    use hc_proto::{Client, Terminal, Transport};
    use serde_json::{Value, json};
    use std::ffi::OsString;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::process;
    use std::time::Duration;
    use tokio::time::{sleep, timeout};

    #[derive(Parser)]
    struct Cli {
        #[command(subcommand)]
        command: Internal,
    }

    #[derive(Subcommand)]
    enum Internal {
        #[command(hide = true)]
        TaskSupervisor(SupervisorArgs),
        #[command(hide = true)]
        TaskFakeRunner(FakeRunnerArgs),
    }

    pub fn run() -> Result<()> {
        match std::env::args().nth(1).as_deref() {
            Some("task-supervisor" | "task-fake-runner") => match Cli::parse().command {
                Internal::TaskSupervisor(args) => args.run(Fixture::open),
                Internal::TaskFakeRunner(args) => args.run(),
            },
            _ if std::env::vars_os().any(|(key, _)| key.to_string_lossy().starts_with("HC_") && key != "HC_BIN") => {
                // Transport::Spawn inherits the caller's environment. Drop
                // any socket or terminal overrides before exercising it.
                let mut child = process::Command::new(std::env::current_exe()?);
                for (key, _) in std::env::vars_os() {
                    if key.to_string_lossy().starts_with("HC_") && key != "HC_BIN" {
                        child.env_remove(key);
                    }
                }
                ensure!(child.status()?.success(), "scratch supervisor test failed");
                Ok(())
            }
            _ => tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?
                .block_on(async { timeout(Duration::from_secs(45), exercise()).await? }),
        }
    }

    struct Fixture {
        path: PathBuf,
        rows: Vec<ActiveAttempt>,
    }

    impl Fixture {
        fn open(path: &Path) -> Result<Self> {
            let rows = if path.exists() {
                serde_json::from_slice(&fs::read(path)?)?
            } else {
                vec![]
            };
            Ok(Self {
                path: path.into(),
                rows,
            })
        }
        fn save(&self) -> Result<()> {
            let tmp = self.path.with_extension("tmp");
            fs::write(&tmp, serde_json::to_vec(&self.rows)?)?;
            fs::rename(tmp, &self.path)?;
            Ok(())
        }
        fn row(&mut self, id: AttemptId) -> Result<&mut ActiveAttempt> {
            self.rows.iter_mut().find(|a| a.launch.attempt == id).context("bad ID")
        }
    }

    impl Store for Fixture {
        fn command(&mut self, command: Command, _: i64) -> Result<Reply> {
            match command {
                Command::Create { name, root, workspaces } => {
                    fs::write(self.path.with_extension("root"), &root)?;
                    return Ok(Reply::Project(Project {
                        id: ProjectId(1),
                        name,
                        root,
                        workspaces,
                    }));
                }
                Command::Submit {
                    project,
                    route,
                    fake,
                    key,
                    ..
                } => {
                    let id = key.parse::<i64>()?;
                    let request = RequestId(id);
                    let task = TaskId(id);
                    if self.row(AttemptId(id)).is_err() {
                        self.rows.push(ActiveAttempt {
                            launch: Launch {
                                project,
                                request,
                                task,
                                attempt: AttemptId(id),
                                route,
                                fake,
                                job: None,
                                root: fs::read_to_string(self.path.with_extension("root"))?,
                            },
                            state: TaskState::Queued,
                            preparing: false,
                            terminal: None,
                            control: None,
                        });
                        self.save()?;
                        if id == 6 {
                            process::exit(6)
                        }
                    }
                    return Ok(Reply::Saved {
                        request,
                        task: Some(task),
                    });
                }
                Command::Approve { attempt } => {
                    let row = self.row(attempt)?;
                    ensure!(matches!(row.state, TaskState::Blocked { .. }), "not blocked");
                    row.control = Some(Control::Approve);
                    row.state = TaskState::Running;
                    // Lose the reply and stop before delivering this control.
                    self.save()?;
                    process::exit(5)
                }
                Command::Release { attempt } => self.row(attempt)?.control = Some(Control::Release),
                Command::Cancel { request } => {
                    let row = self.row(AttemptId(request.0))?;
                    row.control = Some(Control::Cancel);
                    row.state = TaskState::Cancelling;
                }
                _ => bail!("unexpected command"),
            }
            self.save()?;
            Ok(Reply::Ok)
        }

        fn active_attempts(&self) -> Result<Vec<ActiveAttempt>> {
            Ok(self
                .rows
                .iter()
                .filter(|a| {
                    !matches!(
                        a.state,
                        TaskState::Queued | TaskState::Cancelled | TaskState::Succeeded | TaskState::Failed
                    )
                })
                .cloned()
                .collect())
        }

        fn reserve_next(&mut self, _: i64) -> Result<Option<Launch>> {
            if self.active_attempts()?.len() >= 5 {
                return Ok(None);
            }
            let Some(next) = self.rows.iter_mut().find(|a| a.state == TaskState::Queued) else {
                return Ok(None);
            };
            next.state = TaskState::Starting;
            next.preparing = true;
            let job = next.launch.clone();
            self.save()?;
            if job.attempt == AttemptId(7) {
                process::exit(7)
            }
            Ok(Some(job))
        }

        fn begin_launch(&mut self, id: AttemptId) -> Result<()> {
            if id == AttemptId(12) {
                // The manifest exists but the RPC isn't permitted yet.
                process::exit(12)
            }
            let row = self.row(id)?;
            ensure!(row.preparing && row.state == TaskState::Starting, "unexpected launch");
            row.preparing = false;
            self.save()?;
            if id == AttemptId(13) {
                // Indistinguishable from a lost launch reply.
                process::exit(13)
            }
            Ok(())
        }

        fn observe(&mut self, id: AttemptId, o: Observation, _: i64) -> Result<()> {
            // Simulate an ignored observation, then a crash before commit.
            if id == AttemptId(8) && matches!(o, Observation::Succeeded { .. }) {
                let marker = self.path.with_extension("retry");
                if !marker.exists() {
                    fs::write(marker, b"ignored")?;
                    return Ok(());
                }
                if fs::read(&marker)? == b"ignored" {
                    fs::write(marker, b"retry")?;
                    process::exit(8)
                }
            }
            let row = self.row(id)?;
            match o {
                Observation::Launched { terminal } => {
                    if matches!(id, AttemptId(1 | 8)) {
                        process::exit(1)
                    }
                    row.terminal = Some(terminal);
                }
                Observation::Running { terminal } => {
                    row.terminal = Some(terminal);
                    row.state = TaskState::Running;
                }
                Observation::Blocked { reason, action } => row.state = TaskState::Blocked { reason, action },
                Observation::Cancelled => row.state = TaskState::Cancelled,
                Observation::Succeeded { .. } => row.state = TaskState::Succeeded,
                Observation::Planned { .. } | Observation::Completed { .. } => bail!("unexpected provider result"),
                Observation::Failed { .. } => row.state = TaskState::Failed,
                Observation::Unknown { reason } => row.state = TaskState::Unknown { reason },
            }
            let crash = id == AttemptId(9) && row.state == TaskState::Succeeded;
            self.save()?;
            if crash {
                // Commit succeeded but cleanup never ran.
                process::exit(9)
            }
            Ok(())
        }
    }

    struct Core {
        dir: tempfile::TempDir,
        hc: PathBuf,
        env: Vec<(OsString, OsString)>,
    }

    impl Core {
        fn start() -> Result<Option<Self>> {
            let hc = PathBuf::from(std::env::var_os("HC_BIN").unwrap_or_else(|| "hc".into()));
            if process::Command::new(&hc).arg("--version").output().is_err() {
                eprintln!("skipping: hc not installed");
                return Ok(None);
            }
            let scratch = tempfile::Builder::new()
                .permissions(fs::Permissions::from_mode(0o700))
                .tempdir_in("/tmp")?;
            let dir = scratch.path();
            let env = vec![
                ("HC_SESSION".into(), "hic".into()),
                ("XDG_RUNTIME_DIR".into(), dir.join("r").into()),
                ("XDG_CONFIG_HOME".into(), dir.join("c").into()),
                ("XDG_STATE_HOME".into(), dir.join("s").into()),
                ("HOME".into(), dir.into()),
                ("SHELL".into(), "/bin/sh".into()),
                ("PATH".into(), std::env::var_os("PATH").unwrap()),
            ];
            Ok(Some(Self { dir: scratch, hc, env }))
        }

        fn transport(&self) -> Transport {
            Transport::Spawn {
                program: self.hc.clone(),
                args: vec!["connect".into()],
                cwd: Some(self.dir.path().into()),
                env: self.env.clone(),
            }
        }

        fn hc(&self, args: &[&str]) -> Option<Value> {
            let output = process::Command::new(&self.hc)
                .args(args)
                .env_clear()
                .envs(self.env.clone())
                .current_dir(&self.dir)
                .output()
                .ok()?;
            serde_json::from_slice(&output.stdout).ok()
        }
    }

    impl Drop for Core {
        fn drop(&mut self) {
            let status = self.hc(&["server", "status"]).unwrap_or_default();
            self.hc(&["server", "stop"]);
            if let Some(holders) = status["holders"].as_array() {
                for pid in holders.iter().filter_map(|h| h["pid"].as_i64()) {
                    let _ = process::Command::new("kill").arg(pid.to_string()).output();
                }
            }
        }
    }

    fn submit(id: i64, fake: Fake) -> Command {
        Command::Submit {
            project: ProjectId(1),
            route: if matches!(id, 1 | 7 | 8) {
                Route::Lead
            } else {
                Route::Direct
            },
            fake,
            caller: "client".into(),
            key: id.to_string(),
            text: "$(touch should-not-exist)\n雪".into(),
        }
    }

    async fn until(path: &Path, condition: impl Fn(&[ActiveAttempt]) -> bool) -> Result<()> {
        for _ in 0..160 {
            let rows = Fixture::open(path)?.rows;
            if condition(&rows) {
                return Ok(());
            }
            sleep(Duration::from_millis(50)).await;
        }
        bail!("timed out with {:?}", Fixture::open(path)?.rows)
    }

    async fn terminals(c: &Client) -> Result<Vec<Terminal>> {
        Ok(serde_json::from_value(
            c.call("terminal.list", json!({"all":true})).await?["terminals"].take(),
        )?)
    }

    async fn stopped(c: &Client, state: &Path) -> Result<()> {
        let state = state.canonicalize()?;
        timeout(Duration::from_secs(6), async {
            loop {
                if !terminals(c).await?.iter().any(|t| {
                    t.is_live()
                        && t.labels.contains_key("corgi.supervisor")
                        && t.argv.iter().any(|arg| Path::new(arg) == state)
                }) {
                    return Ok(());
                }
                sleep(Duration::from_millis(50)).await;
            }
        })
        .await?
    }

    async fn exercise() -> Result<()> {
        let Some(core) = Core::start()? else { return Ok(()) };
        let session = core.transport();
        let client = Client::connect(&session).await?;
        let id = client.hello().core.id.clone();
        let socket = Transport::Socket(core.dir.path().join("r/herdr-core/hic.sock"));
        let state = core.dir.path().join("state");
        let db = state.join("tasks").join(&id).join("tasks.db");
        let attempt = |n| db.parent().unwrap().join(format!("attempt-{n}"));
        let (left, right) = tokio::join!(
            call(&session, &state, Command::Health),
            call(&socket, &state, Command::Health)
        );
        let expected = Reply::Health {
            version: PROTOCOL_VERSION,
            core_id: id,
        };
        assert_eq!(left?, expected);
        assert_eq!(right?, expected);
        assert_eq!(terminals(&client).await?.len(), 1);
        let alias = core.dir.path().join("alias");
        std::os::unix::fs::symlink(&core.dir, &alias)?;
        let create = Command::Create {
            name: "demo".into(),
            root: alias.display().to_string(),
            workspaces: vec![],
        };
        let Reply::Project(project) = call(&socket, &state, create.clone()).await? else {
            bail!("failed create")
        };
        assert_eq!(Path::new(&project.root), core.dir.path().canonicalize()?);

        call(&socket, &state, submit(1, Fake::Hold)).await?;
        stopped(&client, &state).await?;
        call(&session, &state, Command::Health).await?;
        until(&db, |a| a[0].state == TaskState::Running).await?;
        for i in 2..=5 {
            call(
                &socket,
                &state,
                submit(i, if i == 5 { Fake::Approval } else { Fake::Hold }),
            )
            .await?;
        }
        until(&db, |a| {
            a[..4].iter().all(|r| r.state == TaskState::Running) && matches!(a[4].state, TaskState::Blocked { .. })
        })
        .await?;
        let live = terminals(&client)
            .await?
            .into_iter()
            .filter(|t| t.is_live())
            .collect::<Vec<_>>();
        assert_eq!(live.len(), 6);
        assert!(live.iter().all(|t| !t.keep
            && t.parent.is_none()
            && t.extra["notify"] == false
            && t.extra["die_with_parent"] == false));
        assert!(!core.dir.path().join("should-not-exist").exists());

        assert!(call(&socket, &state, submit(6, Fake::Complete)).await.is_err());
        stopped(&client, &state).await?;
        let (left, right) = tokio::join!(
            call(&session, &state, submit(6, Fake::Complete)),
            call(&socket, &state, submit(6, Fake::Complete))
        );
        let saved = Reply::Saved {
            request: RequestId(6),
            task: Some(TaskId(6)),
        };
        assert_eq!(left?, saved);
        assert_eq!(right?, saved);
        let rows = Fixture::open(&db)?.rows;
        assert_eq!(rows.len(), 6);
        assert_eq!(rows[5].state, TaskState::Queued);
        let live = terminals(&client).await?;
        let _ = client.call("server.restart", json!({})).await;
        client.closed().await;
        let client = Client::reconnect(&socket, Duration::from_millis(100)).await?;
        for term in live.into_iter().filter(Terminal::is_live) {
            let after = client.get(&term.address).await?;
            assert!(after.is_live() && after.pid == term.pid);
        }
        let release = Command::Release { attempt: AttemptId(1) };
        assert_eq!(call(&socket, &state, release).await?, Reply::Ok);
        until(&db, |a| a[0].state == TaskState::Succeeded).await?;
        let approve = Command::Approve { attempt: AttemptId(5) };
        assert!(call(&socket, &state, approve).await.is_err());
        stopped(&client, &state).await?;
        let cancel = Command::Cancel { request: RequestId(2) };
        assert_eq!(call(&socket, &state, cancel).await?, Reply::Ok);
        until(&db, |a| {
            [0, 4, 5].iter().all(|i| a[*i].state == TaskState::Succeeded) && a[1].state == TaskState::Cancelled
        })
        .await?;
        let rows = Fixture::open(&db)?.rows;
        assert!(!client.get(rows[1].terminal.as_ref().unwrap()).await?.is_live());
        assert_eq!(rows[2].state, TaskState::Running);
        call(&socket, &state, Command::Health).await?;
        for n in [1, 2, 5, 6] {
            assert!(!attempt(n).try_exists()?);
        }
        for n in [3, 4] {
            assert!(attempt(n).join("runner").is_file());
            assert!(attempt(n).join("launch").is_file());
        }
        call(&socket, &state, submit(7, Fake::Complete)).await?;
        stopped(&client, &state).await?;
        call(&socket, &state, Command::Health).await?;
        until(&db, |a| a[6].state == TaskState::Failed).await?;
        call(&socket, &state, submit(8, Fake::Complete)).await?;
        stopped(&client, &state).await?;
        while !terminals(&client)
            .await?
            .iter()
            .any(|t| t.labels.get("corgi.attempt").is_some_and(|a| a == "8") && !t.is_live())
        {
            sleep(Duration::from_millis(50)).await;
        }
        call(&socket, &state, Command::Health).await?;
        stopped(&client, &state).await?;
        assert_eq!(Fixture::open(&db)?.rows[7].state, TaskState::Running);
        for name in ["launch", "runner", "outcome"] {
            assert!(attempt(8).join(name).is_file());
        }
        call(&socket, &state, Command::Health).await?;
        until(&db, |a| a[7].state == TaskState::Succeeded && !attempt(8).exists()).await?;
        let all = terminals(&client).await?;
        assert_eq!(all.iter().filter(|t| t.labels.contains_key("corgi.attempt")).count(), 7);
        assert!(
            !all.iter()
                .any(|t| t.labels.get("corgi.attempt").is_some_and(|a| a == "7"))
        );
        call(&socket, &state, submit(9, Fake::Complete)).await?;
        stopped(&client, &state).await?;
        assert_eq!(Fixture::open(&db)?.rows[8].state, TaskState::Succeeded);
        let leftover = fs::read(attempt(9).join("outcome"))?;
        call(&socket, &state, submit(10, Fake::Complete)).await?;
        until(&db, |a| a[9].state == TaskState::Succeeded && !attempt(10).exists()).await?;
        assert_eq!(fs::read(attempt(9).join("outcome"))?, leftover);
        assert!(!core.dir.path().join("should-not-exist").exists());

        // Even if a directory already exists, preparation failed before intent.
        fs::create_dir(attempt(11))?;
        fs::write(attempt(11).join("notes"), "untouched")?;
        call(&socket, &state, submit(11, Fake::Complete)).await?;
        until(&db, |a| a[10].state == TaskState::Failed).await?;
        assert_eq!(fs::read(attempt(11).join("notes"))?, b"untouched");

        for n in [12, 13] {
            call(&socket, &state, submit(n, Fake::Complete)).await?;
            stopped(&client, &state).await?;
            assert!(attempt(n).join("launch").is_file());
            call(&socket, &state, Command::Health).await?;
        }
        until(&db, |a| {
            a[11].state == TaskState::Failed && matches!(a[12].state, TaskState::Unknown { .. })
        })
        .await?;
        call(&socket, &state, Command::Cancel { request: RequestId(13) }).await?;
        until(&db, |a| {
            a[12].control == Some(Control::Cancel) && matches!(a[12].state, TaskState::Unknown { .. })
        })
        .await?;
        assert!(!terminals(&client).await?.iter().any(|t| matches!(
            t.labels.get("corgi.attempt").map(String::as_str),
            Some("11" | "12" | "13")
        )));

        // Both stores allocate attempt 1. The first finished record is still
        // visible when the second supervisor dies before saving its address.
        let other = core.dir.path().join("other-state");
        let other_db = other.join("tasks").join(&client.hello().core.id).join("tasks.db");
        call(&socket, &other, create).await?;
        call(&socket, &other, submit(1, Fake::Hold)).await?;
        stopped(&client, &other).await?;
        call(&socket, &other, Command::Health).await?;
        until(&other_db, |a| a[0].state == TaskState::Running).await?;
        let first = client.get(rows[0].terminal.as_ref().unwrap()).await?;
        let second = client
            .get(Fixture::open(&other_db)?.rows[0].terminal.as_ref().unwrap())
            .await?;
        assert!(!first.is_live() && second.is_live());
        assert_ne!(first.labels["corgi.launch"], second.labels["corgi.launch"]);
        assert_eq!(first.labels["corgi.attempt"], second.labels["corgi.attempt"]);
        call(&socket, &other, Command::Cancel { request: RequestId(1) }).await?;
        until(&other_db, |a| {
            a[0].state == TaskState::Cancelled && !other_db.parent().unwrap().join("attempt-1").exists()
        })
        .await?;
        assert!(!client.get(&second.address).await?.is_live());
        assert!(!client.get(&first.address).await?.is_live());
        assert_eq!(Fixture::open(&db)?.rows[0].state, TaskState::Succeeded);
        eprintln!("isolated supervisor and fake runner recovery passed");
        Ok(())
    }
}

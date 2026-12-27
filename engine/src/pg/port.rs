//! Engine-checked port boundary: schema specs, verified 4-outcome outbox FSM,
//! async DB-isolated stdio JSON-lines bridge to a stateless TypeScript worker,
//! and a declared-worker runner (`Store::WORKERS`).
use super::{Binding, Error, Store, pool};
use crate::{
    Port, PortOutcome,
    fsm::{Finite, Parallel, Proof, Region, Report, Step},
};
use serde::{Deserialize, Serialize};
use std::{
    future::{Future, poll_fn},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::Mutex,
    time::timeout,
};
use tokio_postgres::{AsyncMessage, Transaction};
use uuid::Uuid;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(35);

/// Compiled JSON Schema specification for one declared external port.
#[derive(Clone, Debug, Serialize)]
pub struct PortSpec {
    pub name: &'static str,
    pub input: serde_json::Value,
    pub output: serde_json::Value,
}

impl PortSpec {
    pub fn of<P: Port>() -> Self {
        Self {
            name: P::NAME,
            input: serde_json::json!(schemars::schema_for!(P::Input)),
            output: serde_json::json!(schemars::schema_for!(P::Output)),
        }
    }
}

/// Declares a Rust-owned background worker, the Postgres tables it writes, and
/// the external ports it invokes. Exported in `--plan` and `ONTOLOGY.md`.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct WorkerSpec {
    pub name: &'static str,
    pub writes: &'static [&'static str],
    pub ports: &'static [&'static str],
}

pub(super) fn validate_ports(ports: &[PortSpec]) -> Result<(), Error> {
    let mut seen = std::collections::BTreeSet::new();
    for spec in ports {
        port_name(spec.name)?;
        if !seen.insert(spec.name) {
            return Err(format!("Duplicate Store::ports() declaration for `{}`", spec.name).into());
        }
    }
    if !ports.is_empty() {
        outbox_proof().map_err(Error::from)?;
    }
    Ok(())
}

pub(super) fn validate_workers(
    workers: &[WorkerSpec],
    schema: &[Binding],
    ports: &[PortSpec],
) -> Result<(), Error> {
    let mut seen = std::collections::BTreeSet::new();
    for worker in workers {
        port_name(worker.name)?;
        if !seen.insert(worker.name) {
            return Err(
                format!("Duplicate Store::WORKERS declaration for `{}`", worker.name).into(),
            );
        }
        if !schema.is_empty() {
            for &table in worker.writes {
                if !schema.iter().any(|b| !b.view && b.name == table) {
                    return Err(format!(
                        "Worker `{}` declares write to unknown base table `{table}`",
                        worker.name
                    )
                    .into());
                }
            }
        }
        for &port in worker.ports {
            if !ports.iter().any(|p| p.name == port) {
                return Err(format!(
                    "Worker `{}` references undeclared port `{port}`",
                    worker.name
                )
                .into());
            }
        }
    }
    Ok(())
}

pub(super) fn port_name(name: &str) -> Result<&str, Error> {
    let valid = !name.is_empty()
        && name.len() <= 64
        && name.as_bytes()[0].is_ascii_lowercase()
        && name.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
        });
    if !valid {
        return Err(format!("Invalid port or worker name {name:?}").into());
    }
    Ok(name)
}

/// Durable phase of an outbox row across Tx 1 (claim/suppress) and Tx 2 (settle).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Finite, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutboxPhase {
    Queued,
    Suppressed,
    Uncertain,
    Captured,
    Refused,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Finite)]
pub enum OutboxEvent {
    Suppress,
    Claim,
    Accepted,
    Declined,
    PreflightFailed,
    Lost,
}

impl Region<OutboxEvent> for OutboxPhase {
    fn react(self, event: OutboxEvent) -> Step<Self> {
        use {OutboxEvent::*, OutboxPhase::*, Step::*};
        match (self, event) {
            (Queued, Suppress) => To(Suppressed),
            (Queued, Claim) => To(Uncertain),
            (Uncertain, Accepted) => To(Captured),
            (Uncertain, Declined) => To(Refused),
            // PreflightFailed guarantees sent === false, so the row returns to Queued.
            (Uncertain, PreflightFailed) => To(Queued),
            // Lost means remote state is unknown; keep Uncertain for reconciliation.
            (Uncertain, Lost) => To(Uncertain),
            _ => Refuse,
        }
    }
}

impl OutboxPhase {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Suppressed => "suppressed",
            Self::Uncertain => "uncertain",
            Self::Captured => "captured",
            Self::Refused => "refused",
        }
    }

    pub fn transition(self, event: OutboxEvent) -> Option<Self> {
        (self,).step(event).map(|(next,)| next)
    }

    pub fn settle<O>(self, outcome: &PortOutcome<O>) -> Option<Self> {
        let event = match outcome {
            PortOutcome::Accepted { .. } => OutboxEvent::Accepted,
            PortOutcome::Declined { .. } => OutboxEvent::Declined,
            PortOutcome::PreflightFailed { .. } => OutboxEvent::PreflightFailed,
            PortOutcome::Lost { .. } | PortOutcome::Mismatch { .. } => OutboxEvent::Lost,
        };
        self.transition(event)
    }
}

pub fn outbox_proof() -> Result<Report, String> {
    use {OutboxEvent::*, OutboxPhase::*};
    Proof::new("Outbox", (Queued,))
        .law(
            "Ineligible work is suppressed before external I/O",
            Suppress,
            Queued,
            Suppressed,
        )
        .law(
            "Eligible work commits as uncertain before external I/O",
            Claim,
            Queued,
            Uncertain,
        )
        .law(
            "Accepted delivery captures its receipt",
            Accepted,
            Uncertain,
            Captured,
        )
        .law(
            "Definite refusal settles as refused",
            Declined,
            Uncertain,
            Refused,
        )
        .law(
            "Preflight failure returns unsent work to queued",
            PreflightFailed,
            Uncertain,
            Queued,
        )
        .law(
            "Lost or unreadable reply leaves claimed work uncertain",
            Lost,
            Uncertain,
            Uncertain,
        )
        .check()
}

fn is_forbidden_env(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    upper == "C1_DATABASE"
        || upper == "DATABASE_URL"
        || upper == "KIT_DB"
        || upper == "C1_PG_CA_FILE"
        || upper.starts_with("PG")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ready {
    v: u8,
}

#[derive(Serialize)]
struct Request<'a, I> {
    id: Uuid,
    port: &'static str,
    input: &'a I,
}

#[derive(Deserialize)]
struct Reply<O> {
    id: Uuid,
    #[serde(flatten)]
    outcome: PortOutcome<O>,
}

/// Run `P::validate_reply` on any `PortOutcome::Accepted` outcome, turning a
/// validation failure into `PortOutcome::Mismatch` (which quarantines the outbox
/// row as `uncertain` without posting money or retrying).
pub fn validate_outcome<P: Port>(
    input: &P::Input,
    outcome: PortOutcome<P::Output>,
) -> PortOutcome<P::Output> {
    match outcome {
        PortOutcome::Accepted { output } => match P::validate_reply(input, &output) {
            Ok(()) => PortOutcome::Accepted { output },
            Err(reason) => PortOutcome::Mismatch { reason },
        },
        other => other,
    }
}

/// Async stdio JSON-lines bridge to a stateless Bun port worker.
/// Clears environment variables, passes `--no-env-file` so Bun cannot load `.env`,
/// enforces read/write timeouts, and kills the child on drop or timeout.
pub struct PortWorker {
    child: Child,
    input: Option<ChildStdin>,
    output: BufReader<ChildStdout>,
    timeout: Duration,
}

impl PortWorker {
    pub async fn spawn(script: impl AsRef<Path>, env: &[(&str, &str)]) -> Result<Self, Error> {
        Self::spawn_with_options(script, env, None, DEFAULT_TIMEOUT).await
    }

    pub async fn spawn_with_options(
        script: impl AsRef<Path>,
        env: &[(&str, &str)],
        cwd: Option<&Path>,
        call_timeout: Duration,
    ) -> Result<Self, Error> {
        for &(key, _) in env {
            if is_forbidden_env(key) {
                return Err(
                    format!("Refusing to pass database env var {key:?} to port worker").into(),
                );
            }
        }
        let mut cmd = Command::new("bun");
        cmd.arg("--no-env-file")
            .arg("--no-install")
            .arg(script.as_ref())
            .env_clear()
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        if let Some(dir) = cwd {
            cmd.current_dir(dir);
        }
        for key in ["PATH", "HOME", "TMPDIR"] {
            if let Some(val) = std::env::var_os(key) {
                cmd.env(key, val);
            }
        }
        for &(key, val) in env {
            cmd.env(key, val);
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Cannot start port worker: {e}"))?;
        let input = child.stdin.take();
        let stdout = child
            .stdout
            .take()
            .ok_or("Port worker stdout unavailable")?;
        let mut worker = Self {
            child,
            input,
            output: BufReader::new(stdout),
            timeout: call_timeout,
        };
        let handshake_timeout = call_timeout.max(Duration::from_secs(5));
        let ready: Ready = match worker.read_line_json_within(4096, handshake_timeout).await {
            Ok(r) => r,
            Err(e) => {
                worker.kill().await;
                return Err(format!("Port worker handshake failed: {e}").into());
            }
        };
        if ready.v != 1 {
            worker.kill().await;
            return Err(format!("Unsupported port worker version {}", ready.v).into());
        }
        Ok(worker)
    }

    pub fn is_alive(&mut self) -> bool {
        self.input.is_some() && self.child.try_wait().ok().flatten().is_none()
    }

    pub async fn call<P: Port>(&mut self, id: Uuid, input: &P::Input) -> PortOutcome<P::Output> {
        let Some(pipe) = self.input.as_mut() else {
            return PortOutcome::PreflightFailed {
                reason: Some("Port worker closed before send".into()),
            };
        };
        let req = Request {
            id,
            port: P::NAME,
            input,
        };
        let mut frame = match serde_json::to_vec(&req) {
            Ok(bytes) => bytes,
            Err(e) => {
                return PortOutcome::PreflightFailed {
                    reason: Some(format!("Cannot serialize port input: {e}")),
                };
            }
        };
        frame.push(b'\n');
        let wrote = timeout(self.timeout, async {
            pipe.write_all(&frame).await?;
            pipe.flush().await
        })
        .await;
        if !matches!(wrote, Ok(Ok(()))) {
            self.kill().await;
            return PortOutcome::Lost {
                reason: Some("Port worker write interrupted or timed out".into()),
            };
        }
        match self
            .read_line_json::<Reply<P::Output>>(16 * 1024 * 1024)
            .await
        {
            Ok(reply) if reply.id == id => validate_outcome::<P>(input, reply.outcome),
            Ok(_) => {
                self.kill().await;
                PortOutcome::Lost {
                    reason: Some("Port worker replied with mismatched request id".into()),
                }
            }
            Err(reason) => {
                self.kill().await;
                PortOutcome::Lost {
                    reason: Some(reason),
                }
            }
        }
    }

    async fn read_line_json<T: serde::de::DeserializeOwned>(
        &mut self,
        limit: u64,
    ) -> Result<T, String> {
        self.read_line_json_within(limit, self.timeout).await
    }

    async fn read_line_json_within<T: serde::de::DeserializeOwned>(
        &mut self,
        limit: u64,
        wait: Duration,
    ) -> Result<T, String> {
        let mut line = String::new();
        let read = timeout(wait, async {
            let mut limited = (&mut self.output).take(limit);
            limited.read_line(&mut line).await
        })
        .await;
        match read {
            Err(_) => return Err("Port worker timed out".into()),
            Ok(Err(e)) => return Err(format!("Port worker read failed: {e}")),
            Ok(Ok(_)) => {}
        }
        if !line.ends_with('\n') {
            return Err("Missing or oversized port worker reply".into());
        }
        serde_json::from_str(&line).map_err(|e| format!("Malformed port worker reply: {e}"))
    }

    async fn kill(&mut self) {
        self.input.take();
        let _ = self.child.kill().await;
        let _ = self.child.wait().await;
    }

    pub async fn close(mut self) -> Result<(), Error> {
        self.input.take();
        match timeout(Duration::from_secs(5), self.child.wait()).await {
            Ok(Ok(status)) if status.success() => Ok(()),
            Ok(Ok(status)) => Err(format!("Port worker exited with {status}").into()),
            Ok(Err(e)) => Err(e.into()),
            Err(_) => {
                let _ = self.child.kill().await;
                let _ = self.child.wait().await;
                Err("Port worker did not exit cleanly".into())
            }
        }
    }
}

/// Async persistent client for a stateless Bun port worker.
/// Lazily spawns on first call and respawns cleanly after any `Lost` outcome.
pub struct PortClient {
    script: PathBuf,
    env: Vec<(String, String)>,
    timeout: Duration,
    worker: Mutex<Option<PortWorker>>,
}

impl PortClient {
    pub fn new(script: PathBuf, env: Vec<(String, String)>) -> Result<Self, Error> {
        for (k, _) in &env {
            if is_forbidden_env(k) {
                return Err(
                    format!("Refusing to pass database env var {k:?} to port worker").into(),
                );
            }
        }
        Ok(Self {
            script,
            env,
            timeout: DEFAULT_TIMEOUT,
            worker: Mutex::new(None),
        })
    }

    pub async fn call<P: Port>(&self, id: Uuid, input: &P::Input) -> PortOutcome<P::Output> {
        let mut guard = self.worker.lock().await;
        if guard.as_mut().is_none_or(|w| !w.is_alive()) {
            let pairs: Vec<(&str, &str)> = self
                .env
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect();
            match PortWorker::spawn_with_options(&self.script, &pairs, None, self.timeout).await {
                Ok(w) => *guard = Some(w),
                Err(e) => {
                    return PortOutcome::PreflightFailed {
                        reason: Some(e.to_string()),
                    };
                }
            }
        }
        guard
            .as_mut()
            .expect("port worker spawned")
            .call::<P>(id, input)
            .await
    }

    pub async fn close(&self) {
        if let Some(worker) = self.worker.lock().await.take() {
            let _ = worker.close().await;
        }
    }
}

/// Result of Tx 1 (`claim`) inside `Worker::drain_outbox`.
pub enum OutboxClaim<M, I> {
    /// No more queued rows available in this pass.
    Empty,
    /// Row was ineligible and suppressed during Tx 1 (`queued -> suppressed`).
    Suppressed,
    /// Row is eligible; `drain_outbox` transitions it `queued -> uncertain`
    /// using composite `(target_id, id)` and commits Tx 1 before calling the external port.
    Claimed {
        target_id: Uuid,
        id: Uuid,
        meta: M,
        input: I,
    },
}

/// Outcome of one bounded worker or store-consumer pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pass {
    /// No eligible work was found.
    Idle,
    /// At least one item made durable progress; schedule another throttled pass.
    Progress,
    /// Only deferred/backed-off rows remained; wait for the next sweep or wake.
    Deferred,
}

impl Pass {
    /// Merge lane outcomes with priority `Progress > Deferred > Idle`.
    pub fn merge(self, other: Self) -> Self {
        match (self, other) {
            (Self::Progress, _) | (_, Self::Progress) => Self::Progress,
            (Self::Deferred, _) | (_, Self::Deferred) => Self::Deferred,
            (Self::Idle, Self::Idle) => Self::Idle,
        }
    }
}

/// Scoped Postgres execution context for a declared `Store::WORKERS` entry.
/// Replaces unrestricted pool access so every Rust worker is declared in `--plan`
/// and visible in `ONTOLOGY.md`.
pub struct Worker {
    spec: &'static WorkerSpec,
    outboxes: &'static [&'static str],
    sweep: Duration,
}

impl Worker {
    pub fn for_store<M: Store>(name: &'static str) -> Result<Self, Error> {
        if !(1..=300).contains(&M::SWEEP_SECS) {
            return Err(format!(
                "Store::SWEEP_SECS must be in 1..=300, got {}",
                M::SWEEP_SECS
            )
            .into());
        }
        let _ = super::migrate::outbox_triggers_sql(M::OUTBOXES)?;
        let spec = M::WORKERS
            .iter()
            .find(|w| w.name == name)
            .ok_or_else(|| format!("Worker {name:?} is not declared in Store::WORKERS"))?;
        super::holds::check_fences(&[], M::FENCES, &[], &[*spec])?;
        Ok(Self {
            spec,
            outboxes: M::OUTBOXES,
            sweep: Duration::from_secs(u64::from(M::SWEEP_SECS)),
        })
    }

    pub fn spec(&self) -> &'static WorkerSpec {
        self.spec
    }

    pub fn outboxes(&self) -> &'static [&'static str] {
        self.outboxes
    }

    /// Execute one short Postgres transaction and commit on `Ok`.
    pub async fn tx<F, T>(&self, f: F) -> Result<T, Error>
    where
        F: std::ops::AsyncFnOnce(&Transaction<'_>) -> Result<T, Error>,
    {
        let mut db = pool::connect().await?;
        let client: &mut tokio_postgres::Client = &mut db;
        let tx = client.transaction().await?;
        let result = f(&tx).await?;
        tx.commit().await?;
        Ok(result)
    }

    fn validate_outbox_table<P: Port>(&self, table: &'static str) -> Result<&'static str, Error> {
        if !self.outboxes.contains(&table) {
            return Err(format!(
                "Worker `{}` cannot drain outbox table `{table}` not declared in Store::OUTBOXES",
                self.spec.name
            )
            .into());
        }
        if !self.spec.writes.contains(&table) {
            return Err(format!(
                "Worker `{}` cannot drain undeclared outbox table `{table}`",
                self.spec.name
            )
            .into());
        }
        if !self.spec.ports.contains(&P::NAME) {
            return Err(format!(
                "Worker `{}` cannot call undeclared port `{}`",
                self.spec.name,
                P::NAME
            )
            .into());
        }
        super::reader::identifier(table)?;
        Ok(table)
    }

    /// Execute ONE bounded candidate of the proven 2-transaction `OutboxPhase`
    /// lifecycle over `table`, returning `Pass::Progress`, `Pass::Deferred`, or
    /// `Pass::Idle` (plus whether the candidate settled as `Captured`).
    pub async fn drain_outbox_one<P, M, R, Claim, Prepare, Settle>(
        &self,
        client: &PortClient,
        table: &'static str,
        deferred: &mut Vec<(Uuid, Uuid)>,
        mut claim: Claim,
        mut prepare: Prepare,
        mut settle: Settle,
    ) -> Result<(Pass, bool), Error>
    where
        P: Port,
        Claim: for<'a> std::ops::AsyncFnMut(
                &'a Transaction<'_>,
                &'a [(Uuid, Uuid)],
            ) -> Result<OutboxClaim<M, P::Input>, Error>,
        Prepare: for<'a> std::ops::AsyncFnMut(
                Uuid,
                Uuid,
                &'a M,
                OutboxPhase,
                &'a PortOutcome<P::Output>,
            ) -> Result<(OutboxPhase, R), Error>,
        Settle: for<'a> std::ops::AsyncFnMut(
                &'a Transaction<'_>,
                Uuid,
                Uuid,
                M,
                OutboxPhase,
                R,
            ) -> Result<(), Error>,
    {
        let table = self.validate_outbox_table::<P>(table)?;
        let claim_phase = OutboxPhase::Queued
            .transition(OutboxEvent::Claim)
            .expect("Outbox FSM allows Queued -> Uncertain")
            .as_str();
        let claim_sql = format!(
            "UPDATE {table} SET phase = $3 WHERE target_id = $1 AND id = $2 AND phase = 'queued'"
        );
        let lock_uncertain_sql =
            format!("SELECT phase FROM {table} WHERE target_id = $1 AND id = $2 FOR UPDATE");
        let read_phase_sql = format!("SELECT phase FROM {table} WHERE target_id = $1 AND id = $2");
        let settle_sql = format!(
            "UPDATE {table} SET phase = $3 WHERE target_id = $1 AND id = $2 AND phase = 'uncertain'"
        );
        let next = {
            let mut db = pool::connect().await?;
            let client_db: &mut tokio_postgres::Client = &mut db;
            let tx = client_db.transaction().await?;
            let claimed = claim(&tx, deferred).await?;
            if let OutboxClaim::Claimed { target_id, id, .. } = &claimed {
                let updated = tx
                    .execute(&claim_sql, &[target_id, id, &claim_phase])
                    .await?;
                if updated != 1 {
                    return Err(format!(
                        "Outbox `{table}` row ({target_id}, {id}) was not in phase 'queued' during Tx 1 claim"
                    )
                    .into());
                }
            }
            tx.commit().await?;
            claimed
        };
        match next {
            OutboxClaim::Empty => Ok((Pass::Idle, false)),
            OutboxClaim::Suppressed => Ok((Pass::Progress, false)),
            OutboxClaim::Claimed {
                target_id,
                id,
                meta,
                input,
            } => {
                let outcome = client.call::<P>(id, &input).await;
                let initial_phase = OutboxPhase::Uncertain
                    .settle(&outcome)
                    .expect("Outbox FSM settles every PortOutcome from Uncertain");
                let (phase, prepared) =
                    prepare(target_id, id, &meta, initial_phase, &outcome).await?;
                if !matches!(
                    phase,
                    OutboxPhase::Captured
                        | OutboxPhase::Refused
                        | OutboxPhase::Queued
                        | OutboxPhase::Uncertain
                ) {
                    return Err(format!(
                        "Outbox `{table}` prepare returned illegal phase {:?} from Uncertain",
                        phase
                    )
                    .into());
                }
                let phase_str = phase.as_str();
                {
                    let mut db = pool::connect().await?;
                    let client_db: &mut tokio_postgres::Client = &mut db;
                    let tx = client_db.transaction().await?;
                    let current_phase: Option<String> = tx
                        .query_opt(&lock_uncertain_sql, &[&target_id, &id])
                        .await?
                        .map(|r| r.get(0));
                    if current_phase.as_deref() != Some("uncertain") {
                        return Err(format!(
                            "Outbox `{table}` row ({target_id}, {id}) was not in phase 'uncertain' during Tx 2 settle"
                        )
                        .into());
                    }
                    settle(&tx, target_id, id, meta, phase, prepared).await?;
                    let after_phase: String = tx
                        .query_one(&read_phase_sql, &[&target_id, &id])
                        .await?
                        .get(0);
                    if after_phase == "uncertain" && phase_str != "uncertain" {
                        let updated = tx
                            .execute(&settle_sql, &[&target_id, &id, &phase_str])
                            .await?;
                        if updated != 1 {
                            return Err(format!(
                                "Outbox `{table}` row ({target_id}, {id}) failed phase transition to '{phase_str}'"
                            )
                            .into());
                        }
                    } else if after_phase != phase_str {
                        return Err(format!(
                            "Outbox `{table}` row ({target_id}, {id}) settled to '{after_phase}', expected '{phase_str}'"
                        )
                        .into());
                    }
                    tx.commit().await?;
                }
                if phase == OutboxPhase::Captured {
                    Ok((Pass::Progress, true))
                } else if matches!(
                    outcome,
                    PortOutcome::PreflightFailed { .. }
                        | PortOutcome::Lost { .. }
                        | PortOutcome::Mismatch { .. }
                ) {
                    deferred.push((target_id, id));
                    Ok((Pass::Deferred, false))
                } else {
                    Ok((Pass::Progress, false))
                }
            }
        }
    }

    /// Drain all currently eligible queued rows in `table` (for explicit CLI wrappers
    /// and integration tests). Background worker loops should use `drain_outbox_one`
    /// so no lane can starve another.
    pub async fn drain_outbox<P, M, R, Claim, Prepare, Settle>(
        &self,
        client: &PortClient,
        table: &'static str,
        mut claim: Claim,
        mut prepare: Prepare,
        mut settle: Settle,
    ) -> Result<usize, Error>
    where
        P: Port,
        Claim: for<'a> std::ops::AsyncFnMut(
                &'a Transaction<'_>,
                &'a [(Uuid, Uuid)],
            ) -> Result<OutboxClaim<M, P::Input>, Error>,
        Prepare: for<'a> std::ops::AsyncFnMut(
                Uuid,
                Uuid,
                &'a M,
                OutboxPhase,
                &'a PortOutcome<P::Output>,
            ) -> Result<(OutboxPhase, R), Error>,
        Settle: for<'a> std::ops::AsyncFnMut(
                &'a Transaction<'_>,
                Uuid,
                Uuid,
                M,
                OutboxPhase,
                R,
            ) -> Result<(), Error>,
    {
        let mut captured = 0usize;
        let mut deferred: Vec<(Uuid, Uuid)> = Vec::new();
        loop {
            let (pass, was_captured) = self
                .drain_outbox_one::<P, M, R, _, _, _>(
                    client,
                    table,
                    &mut deferred,
                    &mut claim,
                    &mut prepare,
                    &mut settle,
                )
                .await?;
            if was_captured {
                captured += 1;
            }
            if pass == Pass::Idle {
                return Ok(captured);
            }
        }
    }

    /// Run a single-shot async worker pass on a dedicated Tokio runtime.
    pub fn run<F, Fut, T>(self, f: F) -> Result<T, Error>
    where
        F: FnOnce(Self) -> Fut,
        Fut: Future<Output = Result<T, Error>>,
    {
        tokio::runtime::Runtime::new()?.block_on(f(self))
    }

    /// Listen on `c1_outbox_<md5(current_schema())>` with decoupled reconnect,
    /// bounded periodic sweeps (`Store::SWEEP_SECS`), coalesced hints, 100ms
    /// start throttling, and per-pass fair rotation (`Pass::Progress` schedules
    /// another throttled pass).
    pub fn listen<F, R>(self, on_ready: Option<R>, mut on_wake: F) -> Result<(), Error>
    where
        F: std::ops::AsyncFnMut(&Self) -> Result<Pass, Error>,
        R: FnOnce(),
    {
        tokio::runtime::Runtime::new()?.block_on(async move {
            let db = pool::connect().await?;
            if !super::migrate::check_outbox_triggers(&**db, self.outboxes).await? {
                return Err(
                    "Outbox wake triggers are missing or drifted from Store::OUTBOXES. Run ./kit migrate."
                        .into(),
                );
            }
            drop(db);
            run_wake_loop(
                self.spec.name,
                self.sweep,
                on_ready,
                async || on_wake(&self).await,
            )
            .await
        })
    }
}

/// Shared wake/sweep loop used by both `Worker::listen` and the native host's
/// trusted `Store::consume` loop.
///
/// The dedicated `LISTEN c1_outbox_<md5>` reconnect task is completely decoupled
/// from the serial consumer so a listener socket drop NEVER cancels active
/// provider I/O or an in-flight settlement transaction, and sweeps continue
/// during reconnect.
pub(super) async fn run_wake_loop<F, R>(
    name: &'static str,
    default_sweep: Duration,
    mut on_ready: Option<R>,
    mut on_wake: F,
) -> Result<(), Error>
where
    F: std::ops::AsyncFnMut() -> Result<Pass, Error>,
    R: FnOnce(),
{
    let sweep = std::env::var("C1_WORKER_SWEEP_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|&ms| ms >= 50)
        .map(Duration::from_millis)
        .unwrap_or(default_sweep);
    let (wake_tx, mut wake_rx) = tokio::sync::mpsc::channel::<()>(1);
    let (listened_tx, listened_rx) = tokio::sync::watch::channel(false);

    let listener_wake = wake_tx.clone();
    let listener = tokio::spawn(async move {
        loop {
            match subscribe_and_pump(&listener_wake, &listened_tx).await {
                Ok(()) => {
                    eprintln!("Worker `{name}` listener closed; reconnecting");
                }
                Err(e) => {
                    eprintln!("Worker `{name}` listener unavailable: {e}");
                }
            }
            tokio::time::sleep(Duration::from_secs(4)).await;
        }
    });

    struct AbortOnDrop(tokio::task::JoinHandle<()>);
    impl Drop for AbortOnDrop {
        fn drop(&mut self) {
            self.0.abort();
        }
    }
    let _guard = AbortOnDrop(listener);

    let min_gap = Duration::from_millis(100);
    let mut ticker = tokio::time::interval(sweep);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut last_start: Option<tokio::time::Instant> = None;
    let mut progress_pending = false;

    loop {
        if progress_pending {
            progress_pending = false;
            while wake_rx.try_recv().is_ok() {}
        } else {
            tokio::select! {
                _ = ticker.tick() => {}
                msg = wake_rx.recv() => {
                    if msg.is_none() {
                        break;
                    }
                    while wake_rx.try_recv().is_ok() {}
                }
            }
        }
        if let Some(prev) = last_start {
            let elapsed = prev.elapsed();
            if elapsed < min_gap {
                tokio::time::sleep(min_gap - elapsed).await;
                while wake_rx.try_recv().is_ok() {}
            }
        }
        last_start = Some(tokio::time::Instant::now());
        match on_wake().await {
            Ok(pass) => {
                if *listened_rx.borrow()
                    && let Some(ready) = on_ready.take()
                {
                    ready();
                }
                if pass == Pass::Progress {
                    progress_pending = true;
                }
            }
            Err(e) => {
                eprintln!("Worker `{name}` cycle failed: {e}");
            }
        }
    }
    Ok(())
}

async fn subscribe_and_pump(
    wake_tx: &tokio::sync::mpsc::Sender<()>,
    listened_tx: &tokio::sync::watch::Sender<bool>,
) -> Result<(), Error> {
    let database = pool::database()?;
    let (db, mut connection) = timeout(
        Duration::from_secs(5),
        database.config.connect(database.tls.clone()),
    )
    .await??;
    let notify_tx = wake_tx.clone();
    let mut pump = tokio::spawn(async move {
        while let Some(message) = poll_fn(|cx| connection.poll_message(cx)).await {
            if let AsyncMessage::Notification(_) = message? {
                let _ = notify_tx.try_send(());
            }
        }
        Ok::<(), Error>(())
    });
    let subscribed = timeout(Duration::from_secs(5), async {
        let channel: String = db
            .query_one("SELECT 'c1_outbox_' || md5(current_schema())", &[])
            .await?
            .try_get(0)?;
        db.batch_execute(&format!("LISTEN {channel}")).await?;
        Ok::<(), Error>(())
    })
    .await;
    match subscribed {
        Ok(Ok(())) => {
            let _ = listened_tx.send_replace(true);
            let _ = wake_tx.try_send(());
        }
        Ok(Err(e)) => {
            pump.abort();
            return Err(e);
        }
        Err(_) => {
            pump.abort();
            return Err("Worker Postgres LISTEN timed out".into());
        }
    }
    // Keep `db` alive while pumping notifications until socket EOF or error.
    let res = (&mut pump).await;
    drop(db);
    match res {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) => Err(e),
        Err(e) => Err(format!("Worker listener task failed: {e}").into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pg::Column;
    use std::collections::BTreeMap;

    #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
    #[serde(deny_unknown_fields)]
    struct EchoInput {
        mode: String,
    }

    #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
    #[serde(deny_unknown_fields)]
    struct EchoOutput {
        ok: bool,
        has_db_env: bool,
        env_keys: Vec<String>,
    }

    struct EchoPort;
    impl Port for EchoPort {
        const NAME: &'static str = "test.echo";
        type Input = EchoInput;
        type Output = EchoOutput;
    }

    #[test]
    fn outbox_fsm_proof_and_transitions_hold() {
        let report = outbox_proof().expect("Outbox FSM proof must pass");
        let json = serde_json::to_value(&report).unwrap();
        assert_eq!(json["name"], "Outbox");
        assert_eq!(json["states"], 5);

        assert_eq!(
            OutboxPhase::Queued.transition(OutboxEvent::Suppress),
            Some(OutboxPhase::Suppressed)
        );
        assert_eq!(
            OutboxPhase::Queued.transition(OutboxEvent::Claim),
            Some(OutboxPhase::Uncertain)
        );
        assert_eq!(
            OutboxPhase::Uncertain.settle(&PortOutcome::Accepted { output: "r1" }),
            Some(OutboxPhase::Captured)
        );
        assert_eq!(
            OutboxPhase::Uncertain.settle(&PortOutcome::<&str>::Declined {
                reason: Some("bad".into())
            }),
            Some(OutboxPhase::Refused)
        );
        // PreflightFailed guarantees sent === false -> returns cleanly to Queued!
        assert_eq!(
            OutboxPhase::Uncertain.settle(&PortOutcome::<&str>::PreflightFailed { reason: None }),
            Some(OutboxPhase::Queued)
        );
        // Lost and Mismatch mean remote state is unknown/quarantined -> remains Uncertain!
        assert_eq!(
            OutboxPhase::Uncertain.settle(&PortOutcome::<&str>::Lost { reason: None }),
            Some(OutboxPhase::Uncertain)
        );
        assert_eq!(
            OutboxPhase::Uncertain.settle(&PortOutcome::<&str>::Mismatch {
                reason: "account mismatch".into()
            }),
            Some(OutboxPhase::Uncertain)
        );

        struct CheckedPort;
        #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
        struct CheckedIn {
            account: String,
        }
        #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
        struct CheckedOut {
            account: String,
            provider_ref: String,
        }
        impl Port for CheckedPort {
            const NAME: &'static str = "test.checked";
            type Input = CheckedIn;
            type Output = CheckedOut;
            fn validate_reply(input: &Self::Input, output: &Self::Output) -> Result<(), String> {
                if output.account != input.account {
                    return Err("provider_account mismatch".into());
                }
                if output.provider_ref.trim().is_empty() {
                    return Err("empty provider_ref".into());
                }
                Ok(())
            }
        }
        let req = CheckedIn {
            account: "acct_a".into(),
        };
        assert!(matches!(
            validate_outcome::<CheckedPort>(
                &req,
                PortOutcome::Accepted {
                    output: CheckedOut {
                        account: "acct_a".into(),
                        provider_ref: "ref_1".into(),
                    }
                }
            ),
            PortOutcome::Accepted { .. }
        ));
        assert!(matches!(
            validate_outcome::<CheckedPort>(
                &req,
                PortOutcome::Accepted {
                    output: CheckedOut {
                        account: "acct_b".into(),
                        provider_ref: "ref_1".into(),
                    }
                }
            ),
            PortOutcome::Mismatch { ref reason } if reason.contains("provider_account")
        ));
        assert!(matches!(
            validate_outcome::<CheckedPort>(
                &req,
                PortOutcome::Accepted {
                    output: CheckedOut {
                        account: "acct_a".into(),
                        provider_ref: "  ".into(),
                    }
                }
            ),
            PortOutcome::Mismatch { ref reason } if reason.contains("provider_ref")
        ));
        // Terminal states refuse further transitions.
        for terminal in [
            OutboxPhase::Suppressed,
            OutboxPhase::Captured,
            OutboxPhase::Refused,
        ] {
            for &event in OutboxEvent::ALL {
                assert_eq!(terminal.transition(event), None);
            }
        }
    }

    #[tokio::test]
    async fn port_worker_round_trip_blocks_dotenv_and_times_out_hung_child() {
        // Refuse DB env vars explicitly.
        let err = PortWorker::spawn("/nonexistent.ts", &[("C1_DATABASE", "postgres://x")])
            .await
            .err()
            .expect("should refuse C1_DATABASE");
        assert!(err.to_string().contains("C1_DATABASE"));
        assert!(
            PortWorker::spawn("/nonexistent.ts", &[("DATABASE_URL", "postgres://x")])
                .await
                .is_err()
        );
        assert!(
            PortWorker::spawn("/nonexistent.ts", &[("PGHOST", "127.0.0.1")])
                .await
                .is_err()
        );

        // Temp CWD with a `.env` file containing DB secrets: Bun MUST NOT auto-load it.
        let dir = std::env::temp_dir().join(format!("c1-port-test-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(".env"),
            "DATABASE_URL=postgres://secret@127.0.0.1/secret\nC1_DATABASE=postgres://leaked\n",
        )
        .unwrap();
        let script = dir.join("worker.ts");
        std::fs::write(
            &script,
            r#"
process.stdout.write(JSON.stringify({ v: 1 }) + "\n");
for await (const line of console) {
  if (!line.trim()) continue;
  const req = JSON.parse(line);
  const mode = req.input.mode;
  if (mode === "accept") {
    const keys = Object.keys(process.env).sort();
    const hasDb = keys.some(k => k === "C1_DATABASE" || k === "DATABASE_URL" || k === "KIT_DB" || k.startsWith("PG"));
    process.stdout.write(JSON.stringify({ id: req.id, event: "Accepted", output: { ok: true, has_db_env: hasDb, env_keys: keys } }) + "\n");
  } else if (mode === "decline") {
    process.stdout.write(JSON.stringify({ id: req.id, event: "Declined", reason: "rejected" }) + "\n");
  } else if (mode === "preflight") {
    process.stdout.write(JSON.stringify({ id: req.id, event: "PreflightFailed", reason: "bad input" }) + "\n");
  } else if (mode === "hang") {
    await new Promise(() => {});
  } else if (mode === "crash") {
    process.exit(1);
  }
}
"#,
        )
        .unwrap();

        let mut worker = PortWorker::spawn_with_options(
            &script,
            &[("C1_SAFE_FLAG", "yes")],
            Some(&dir),
            Duration::from_millis(300),
        )
        .await
        .unwrap();

        let out = worker
            .call::<EchoPort>(
                Uuid::new_v4(),
                &EchoInput {
                    mode: "accept".into(),
                },
            )
            .await;
        match out {
            PortOutcome::Accepted { output } => {
                assert!(output.ok);
                assert!(
                    !output.has_db_env,
                    "worker leaked DB env (possibly from .env!): {:?}",
                    output.env_keys
                );
                assert!(output.env_keys.contains(&"C1_SAFE_FLAG".to_string()));
                assert!(!output.env_keys.contains(&"C1_DATABASE".to_string()));
                assert!(!output.env_keys.contains(&"DATABASE_URL".to_string()));
            }
            other => panic!("expected Accepted, got {other:?}"),
        }

        let out = worker
            .call::<EchoPort>(
                Uuid::new_v4(),
                &EchoInput {
                    mode: "decline".into(),
                },
            )
            .await;
        assert_eq!(
            out,
            PortOutcome::Declined {
                reason: Some("rejected".into())
            }
        );

        let out = worker
            .call::<EchoPort>(
                Uuid::new_v4(),
                &EchoInput {
                    mode: "preflight".into(),
                },
            )
            .await;
        assert_eq!(
            out,
            PortOutcome::PreflightFailed {
                reason: Some("bad input".into())
            }
        );

        // Hung worker times out cleanly -> Lost, and child is killed!
        let started = tokio::time::Instant::now();
        let out = worker
            .call::<EchoPort>(
                Uuid::new_v4(),
                &EchoInput {
                    mode: "hang".into(),
                },
            )
            .await;
        assert!(
            matches!(out, PortOutcome::Lost { ref reason } if reason.as_deref().is_some_and(|r| r.contains("timed out"))),
            "expected Lost(timed out), got {out:?}"
        );
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(!worker.is_alive());

        // Crashed worker -> Lost!
        let mut worker2 =
            PortWorker::spawn_with_options(&script, &[], Some(&dir), Duration::from_secs(2))
                .await
                .unwrap();
        let out = worker2
            .call::<EchoPort>(
                Uuid::new_v4(),
                &EchoInput {
                    mode: "crash".into(),
                },
            )
            .await;
        assert!(matches!(out, PortOutcome::Lost { .. }));
        assert!(!worker2.is_alive());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn port_spec_and_worker_validation_reject_duplicates_and_unknown_targets() {
        let spec = PortSpec::of::<EchoPort>();
        assert_eq!(spec.name, "test.echo");
        let props: BTreeMap<String, serde_json::Value> =
            serde_json::from_value(spec.input["properties"].clone()).unwrap();
        assert!(props.contains_key("mode"));
        assert!(port_name("dispatch.send").is_ok());
        assert!(port_name("BadName").is_err());
        assert!(port_name("").is_err());
        assert!(validate_ports(std::slice::from_ref(&spec)).is_ok());
        let dup = validate_ports(&[spec.clone(), spec.clone()]).unwrap_err();
        assert!(dup.to_string().contains("Duplicate Store::ports()"));

        crate::pg_table!(table sample_outbox {
            id: ("uuid", true, None),
        });
        let schema = &[sample_outbox::BINDING];
        let good = WorkerSpec {
            name: "sample",
            writes: &["sample_outbox"],
            ports: &["test.echo"],
        };
        assert!(validate_workers(&[good], schema, std::slice::from_ref(&spec)).is_ok());
        assert!(
            validate_workers(
                &[WorkerSpec {
                    name: "bad_table",
                    writes: &["missing_table"],
                    ports: &["test.echo"],
                }],
                schema,
                std::slice::from_ref(&spec),
            )
            .is_err()
        );
        assert!(
            validate_workers(
                &[WorkerSpec {
                    name: "bad_port",
                    writes: &["sample_outbox"],
                    ports: &["unknown.port"],
                }],
                schema,
                &[spec],
            )
            .is_err()
        );
    }
}

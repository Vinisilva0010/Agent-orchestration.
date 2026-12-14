//! PostgreSQL storage for runs and for the at-most-once execution log.
//!
//! Every save checks the version that was read; a stale save is rejected, so
//! two processes cannot both advance the same run.

use std::time::Duration;

use protocol::ModelTier;
use secrecy::{ExposeSecret, SecretString};
use sqlx::{PgPool, postgres::PgPoolOptions};
use thiserror::Error;

use crate::{
    agent::{RunState, ToolCall, ToolOutcome, UNKNOWN_OUTCOME},
    profile::AgentProfile,
};

#[derive(Debug, Error, PartialEq, Eq)]
pub enum StoreError {
    #[error("run not found")]
    NotFound,
    #[error("the run was changed by another process; reload it")]
    Conflict,
    #[error("invalid run data: {0}")]
    Invalid(&'static str),
    #[error("database unavailable")]
    Database,
}

fn db_error(error: sqlx::Error) -> StoreError {
    tracing::error!(error = %error, "engine store query failed");
    StoreError::Database
}

/// Opens a connection pool. Migrations are not applied here: they run with
/// the database owner's connection through `server migrate`.
pub async fn connect(database_url: &SecretString) -> Result<PgPool, String> {
    let pool = PgPoolOptions::new()
        .max_connections(5)
        .acquire_timeout(Duration::from_secs(5))
        .connect(database_url.expose_secret())
        .await
        .map_err(|_| "could not connect to the database".to_string())?;
    Ok(pool)
}

/// Applies the engine migrations. The gateway's migrations live in the same
/// database and are ignored here, as the gateway ignores these.
pub async fn migrate(pool: &PgPool) -> Result<(), sqlx::migrate::MigrateError> {
    let mut migrator = sqlx::migrate!("./migrations");
    migrator.set_ignore_missing(true);
    migrator.run(pool).await
}

/// instructions, tools, approval_tools, max_steps, escalate_to
type ProfileRow = (String, Vec<String>, Vec<String>, i32, Option<String>);

fn tier_from(value: &str) -> Result<ModelTier, StoreError> {
    match value {
        "small" => Ok(ModelTier::Small),
        "standard" => Ok(ModelTier::Standard),
        "large" => Ok(ModelTier::Large),
        _ => Err(StoreError::Invalid("tier")),
    }
}

fn new_run_id() -> Result<String, StoreError> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| StoreError::Invalid("random generator"))?;
    Ok(format!(
        "run_{}",
        bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()
    ))
}

#[derive(Debug, Clone, PartialEq)]
pub struct StoredRun {
    pub id: String,
    pub agent_id: String,
    pub tier: ModelTier,
    pub budget_micros: u64,
    pub version: i64,
    pub state: RunState,
}

pub struct RunStore {
    pool: PgPool,
}

impl RunStore {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn create(
        &self,
        agent_id: &str,
        tier: ModelTier,
        budget_micros: u64,
        state: RunState,
    ) -> Result<StoredRun, StoreError> {
        let id = new_run_id()?;
        let budget = i64::try_from(budget_micros).map_err(|_| StoreError::Invalid("budget"))?;
        let json = serde_json::to_string(&state).map_err(|_| StoreError::Invalid("state"))?;
        sqlx::query(
            "INSERT INTO engine_runs (id, agent_id, tier, budget_micros, status, state) \
             VALUES ($1, $2, $3, $4, $5, $6::jsonb)",
        )
        .bind(&id)
        .bind(agent_id)
        .bind(tier.as_str())
        .bind(budget)
        .bind(state.status.as_str())
        .bind(json)
        .execute(&self.pool)
        .await
        .map_err(db_error)?;
        Ok(StoredRun {
            id,
            agent_id: agent_id.to_string(),
            tier,
            budget_micros,
            version: 1,
            state,
        })
    }

    pub async fn load(&self, id: &str) -> Result<StoredRun, StoreError> {
        let row: Option<(String, String, i64, i64, String)> = sqlx::query_as(
            "SELECT agent_id, tier, budget_micros, version, state::text \
             FROM engine_runs WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_error)?;
        let (agent_id, tier, budget, version, state) = row.ok_or(StoreError::NotFound)?;
        Ok(StoredRun {
            id: id.to_string(),
            agent_id,
            tier: tier_from(&tier)?,
            budget_micros: u64::try_from(budget).map_err(|_| StoreError::Invalid("budget"))?,
            version,
            state: serde_json::from_str(&state).map_err(|_| StoreError::Invalid("state"))?,
        })
    }

    /// What the agent builder set for an agent. `None` when the agent is not
    /// in the workspace (runs started from the command line).
    pub async fn agent_profile(&self, agent_id: &str) -> Result<Option<AgentProfile>, StoreError> {
        let row: Option<ProfileRow> = sqlx::query_as(
            "SELECT instructions, tools, approval_tools, max_steps, escalate_to \
             FROM agents WHERE id = $1",
        )
        .bind(agent_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_error)?;
        let Some((instructions, tools, approval_tools, max_steps, escalate_to)) = row else {
            return Ok(None);
        };
        Ok(Some(AgentProfile {
            instructions,
            tools,
            approval_tools,
            max_steps: u32::try_from(max_steps).map_err(|_| StoreError::Invalid("max_steps"))?,
            escalate_to: escalate_to.as_deref().map(tier_from).transpose()?,
        }))
    }

    /// Saves a new state if the run still has the version that was read.
    pub async fn save(&self, run: StoredRun, state: RunState) -> Result<StoredRun, StoreError> {
        let json = serde_json::to_string(&state).map_err(|_| StoreError::Invalid("state"))?;
        let version: Option<i64> = sqlx::query_scalar(
            "UPDATE engine_runs SET state = $1::jsonb, status = $2, version = version + 1, \
             updated_at = now() WHERE id = $3 AND version = $4 RETURNING version",
        )
        .bind(json)
        .bind(state.status.as_str())
        .bind(&run.id)
        .bind(run.version)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_error)?;
        let version = version.ok_or(StoreError::Conflict)?;
        Ok(StoredRun {
            version,
            state,
            ..run
        })
    }

    /// Records that an irreversible call is starting. Returns the recorded
    /// outcome if the call was started before: the finished result, or an
    /// unknown outcome when an earlier attempt never finished.
    pub async fn begin_execution(
        &self,
        run_id: &str,
        call: &ToolCall,
    ) -> Result<Option<ToolOutcome>, StoreError> {
        let inserted = sqlx::query(
            "INSERT INTO engine_tool_executions (run_id, call_id, tool, state) \
             VALUES ($1, $2, $3, 'started') ON CONFLICT (run_id, call_id) DO NOTHING",
        )
        .bind(run_id)
        .bind(&call.id)
        .bind(&call.name)
        .execute(&self.pool)
        .await
        .map_err(db_error)?
        .rows_affected();
        if inserted == 1 {
            return Ok(None);
        }
        let (state, result, is_error): (String, Option<String>, Option<bool>) = sqlx::query_as(
            "SELECT state, result, is_error FROM engine_tool_executions \
             WHERE run_id = $1 AND call_id = $2",
        )
        .bind(run_id)
        .bind(&call.id)
        .fetch_one(&self.pool)
        .await
        .map_err(db_error)?;
        Ok(Some(match (state.as_str(), result, is_error) {
            ("finished", Some(content), Some(is_error)) => ToolOutcome { content, is_error },
            _ => ToolOutcome {
                content: UNKNOWN_OUTCOME.to_string(),
                is_error: true,
            },
        }))
    }

    pub async fn finish_execution(
        &self,
        run_id: &str,
        call_id: &str,
        outcome: &ToolOutcome,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE engine_tool_executions SET state = 'finished', result = $3, is_error = $4, \
             finished_at = now() WHERE run_id = $1 AND call_id = $2 AND state = 'started'",
        )
        .bind(run_id)
        .bind(call_id)
        .bind(&outcome.content)
        .bind(outcome.is_error)
        .execute(&self.pool)
        .await
        .map_err(db_error)?;
        Ok(())
    }
}

/// A person's request about a run (decision, budget raise or cancellation),
/// recorded by the server and carried out by a worker.
#[derive(Debug, Clone, PartialEq)]
pub struct RunRequest {
    pub id: i64,
    pub run_id: String,
    pub kind: String,
    pub payload: serde_json::Value,
}

impl RunStore {
    /// Claims the oldest pending request. Each request is claimed by exactly
    /// one worker, even with several running.
    pub async fn claim_request(&self) -> Result<Option<RunRequest>, StoreError> {
        let row: Option<(i64, String, String, String)> = sqlx::query_as(
            "UPDATE run_requests SET processed_at = now(), outcome = 'started' \
             WHERE id = (SELECT id FROM run_requests WHERE processed_at IS NULL \
                         ORDER BY id LIMIT 1 FOR UPDATE SKIP LOCKED) \
             RETURNING id, run_id, kind, payload::text",
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(db_error)?;
        row.map(|(id, run_id, kind, payload)| {
            Ok(RunRequest {
                id,
                run_id,
                kind,
                payload: serde_json::from_str(&payload)
                    .map_err(|_| StoreError::Invalid("request"))?,
            })
        })
        .transpose()
    }

    pub async fn finish_request(&self, id: i64, outcome: &str) -> Result<(), StoreError> {
        sqlx::query("UPDATE run_requests SET outcome = left($2, 500) WHERE id = $1")
            .bind(id)
            .bind(outcome)
            .execute(&self.pool)
            .await
            .map_err(db_error)?;
        Ok(())
    }

    /// Sets a run's budget if the run still has the version that was read.
    pub async fn set_budget(
        &self,
        run: StoredRun,
        budget_micros: u64,
    ) -> Result<StoredRun, StoreError> {
        let budget = i64::try_from(budget_micros).map_err(|_| StoreError::Invalid("budget"))?;
        let version: Option<i64> = sqlx::query_scalar(
            "UPDATE engine_runs SET budget_micros = $1, version = version + 1, updated_at = now() \
             WHERE id = $2 AND version = $3 RETURNING version",
        )
        .bind(budget)
        .bind(&run.id)
        .bind(run.version)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_error)?;
        let version = version.ok_or(StoreError::Conflict)?;
        Ok(StoredRun {
            version,
            budget_micros,
            ..run
        })
    }
}

/// A person's request to start a task, after a worker claimed it.
#[derive(Debug, Clone, PartialEq)]
pub enum ClaimedTask {
    /// The run was created and the request points at it. The run has not
    /// been driven yet.
    Started {
        task_start_id: i64,
        run: Box<StoredRun>,
    },
    /// The request was closed without a run.
    Refused { task_start_id: i64, reason: String },
}

pub const AGENT_ARCHIVED: &str = "failed: the agent is archived";

impl RunStore {
    /// Claims the oldest waiting task request. In one transaction it locks
    /// the request (skipping ones other workers hold), creates the run with
    /// the agent's tier and the request's budget, and marks the request
    /// processed with the run's id. A request is therefore started at most
    /// once, and a run never exists without its request pointing at it.
    pub async fn claim_task_start(&self) -> Result<Option<ClaimedTask>, StoreError> {
        let mut tx = self.pool.begin().await.map_err(db_error)?;
        let row: Option<(i64, String, String, i64, String, bool)> = sqlx::query_as(
            "SELECT t.id, t.agent_id, t.task, t.budget_micros, a.tier, a.archived_at IS NOT NULL \
             FROM task_starts t JOIN agents a ON a.id = t.agent_id \
             WHERE t.processed_at IS NULL \
             ORDER BY t.id LIMIT 1 FOR UPDATE OF t SKIP LOCKED",
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?;
        let Some((task_start_id, agent_id, task, budget, tier, archived)) = row else {
            return Ok(None);
        };
        if archived {
            sqlx::query("UPDATE task_starts SET processed_at = now(), outcome = $2 WHERE id = $1")
                .bind(task_start_id)
                .bind(AGENT_ARCHIVED)
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
            tx.commit().await.map_err(db_error)?;
            return Ok(Some(ClaimedTask::Refused {
                task_start_id,
                reason: AGENT_ARCHIVED.to_string(),
            }));
        }
        let tier = tier_from(&tier)?;
        let budget_micros = u64::try_from(budget).map_err(|_| StoreError::Invalid("budget"))?;
        let state = RunState::new(&task);
        let id = new_run_id()?;
        let json = serde_json::to_string(&state).map_err(|_| StoreError::Invalid("state"))?;
        sqlx::query(
            "INSERT INTO engine_runs (id, agent_id, tier, budget_micros, status, state) \
             VALUES ($1, $2, $3, $4, $5, $6::jsonb)",
        )
        .bind(&id)
        .bind(&agent_id)
        .bind(tier.as_str())
        .bind(budget)
        .bind(state.status.as_str())
        .bind(json)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        sqlx::query(
            "UPDATE task_starts SET processed_at = now(), run_id = $2, outcome = 'started' \
             WHERE id = $1",
        )
        .bind(task_start_id)
        .bind(&id)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        tx.commit().await.map_err(db_error)?;
        Ok(Some(ClaimedTask::Started {
            task_start_id,
            run: Box::new(StoredRun {
                id,
                agent_id,
                tier,
                budget_micros,
                version: 1,
                state,
            }),
        }))
    }
}

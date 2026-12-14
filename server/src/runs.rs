//! Runs waiting for a person, and people's requests about them.
//!
//! The server never drives a run or calls the gateway: it checks who may do
//! what and records a request that the engine worker carries out. The
//! database allows one waiting request per run.

use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::{
    http::{ApiError, AppState, CurrentUser, set_actor},
    tasks::clean_task,
};

const MAX_APPROVALS: usize = 100;

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/runs", get(list_waiting))
        .route("/api/runs/{id}/decision", post(decide))
        .route("/api/runs/{id}/budget", post(raise_budget))
        .route("/api/runs/{id}/cancel", post(cancel))
        .route("/api/runs/{id}/messages", post(send_message))
}

/// Administrators act on every agent. Others need a permission on the agent:
/// 'use' to decide, 'manage' to cancel. Viewers never act.
async fn may_act(
    state: &AppState,
    user: &CurrentUser,
    agent_id: &str,
    manage: bool,
) -> Result<bool, ApiError> {
    may_act_as(&state.pool, user.id, user.role, agent_id, manage).await
}

async fn may_act_as(
    pool: &PgPool,
    user_id: i64,
    role: &str,
    agent_id: &str,
    manage: bool,
) -> Result<bool, ApiError> {
    match role {
        "admin" => return Ok(true),
        "viewer" => return Ok(false),
        _ => {}
    }
    let level: Option<String> = sqlx::query_scalar(
        "SELECT level FROM agent_permissions WHERE user_id = $1 AND agent_id = $2",
    )
    .bind(user_id)
    .bind(agent_id)
    .fetch_optional(pool)
    .await?;
    Ok(match level.as_deref() {
        Some("manage") => true,
        Some("use") => !manage,
        _ => false,
    })
}

struct Run {
    agent_id: String,
    status: String,
    budget_micros: i64,
    pending_ids: Vec<String>,
}

async fn load_run(state: &AppState, run_id: &str) -> Result<Run, ApiError> {
    load_run_from(&state.pool, run_id).await
}

async fn load_run_from(pool: &PgPool, run_id: &str) -> Result<Run, ApiError> {
    let row: Option<(String, String, i64, String)> = sqlx::query_as(
        "SELECT agent_id, status, budget_micros, coalesce(state->'pending', '[]'::jsonb)::text \
         FROM engine_runs WHERE id = $1",
    )
    .bind(run_id)
    .fetch_optional(pool)
    .await?;
    let (agent_id, status, budget_micros, pending) = row.ok_or_else(ApiError::not_found)?;
    let pending: Value = serde_json::from_str(&pending).unwrap_or(Value::Null);
    let pending_ids = pending
        .as_array()
        .map(|calls| {
            calls
                .iter()
                .filter_map(|call| call.get("id")?.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    Ok(Run {
        agent_id,
        status,
        budget_micros,
        pending_ids,
    })
}

async fn record_request(
    state: &AppState,
    user: &CurrentUser,
    run_id: &str,
    kind: &'static str,
    payload: Value,
) -> Result<StatusCode, ApiError> {
    record_request_as(
        &state.pool,
        &format!("user:{}", user.id),
        user.id,
        run_id,
        kind,
        payload,
    )
    .await
}

async fn record_request_as(
    pool: &PgPool,
    actor: &str,
    user_id: i64,
    run_id: &str,
    kind: &'static str,
    payload: Value,
) -> Result<StatusCode, ApiError> {
    let mut tx = pool.begin().await?;
    set_actor(&mut tx, actor).await?;
    let result = sqlx::query(
        "INSERT INTO run_requests (run_id, kind, payload, requested_by) VALUES ($1, $2, $3::jsonb, $4)",
    )
    .bind(run_id)
    .bind(kind)
    .bind(payload.to_string())
    .bind(user_id)
    .execute(&mut *tx)
    .await;
    match result {
        Ok(_) => {}
        Err(sqlx::Error::Database(error)) if error.is_unique_violation() => {
            return Err(ApiError::conflict(
                "request_pending",
                "a request for this run is already waiting for the engine",
            ));
        }
        Err(error) => return Err(error.into()),
    }
    tx.commit().await?;
    Ok(StatusCode::ACCEPTED)
}

#[derive(Serialize)]
struct WaitingRun {
    id: String,
    agent_id: String,
    agent_name: Option<String>,
    status: String,
    task: String,
    budget_micros: i64,
    cost_micros: Option<i64>,
    /// Every call the run waits on, as the engine saved it.
    pending: Value,
    /// The calls that need a person's decision, described for people.
    approvals: Vec<crate::run_views::Approval>,
    can_decide: bool,
    can_cancel: bool,
}

type WaitingRow = (
    String,
    String,
    Option<String>,
    String,
    String,
    i64,
    Option<i64>,
    String,
    Option<String>,
);

/// Runs waiting for a person, with the same visibility as agents: others
/// than administrators see runs of agents they hold a permission on, while
/// the agent is not archived.
async fn list_waiting(
    State(state): State<AppState>,
    user: CurrentUser,
) -> Result<Json<Vec<WaitingRun>>, ApiError> {
    let rows: Vec<WaitingRow> = sqlx::query_as(
        "SELECT r.id, r.agent_id, a.display_name, r.status, \
                left(coalesce(t.task, r.state #>> '{messages,0,content,0,text}', ''), 300), \
                r.budget_micros, (r.state->>'cost_micros')::bigint, r.state::text, p.level \
         FROM engine_runs r \
         LEFT JOIN agents a ON a.id = r.agent_id \
         LEFT JOIN task_starts t ON t.run_id = r.id \
         LEFT JOIN agent_permissions p ON p.agent_id = r.agent_id AND p.user_id = $2 \
         WHERE r.status IN ('awaiting_approval', 'awaiting_budget') \
           AND ($1 OR (p.user_id IS NOT NULL AND a.id IS NOT NULL AND a.archived_at IS NULL)) \
         ORDER BY r.updated_at",
    )
    .bind(user.role == "admin")
    .bind(user.id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(
        rows.into_iter()
            .map(
                |(
                    id,
                    agent_id,
                    agent_name,
                    status,
                    task,
                    budget_micros,
                    cost_micros,
                    run_state,
                    level,
                )| {
                    let run_state: Value = serde_json::from_str(&run_state).unwrap_or(Value::Null);
                    let (may_decide, may_cancel) = match (user.role, level.as_deref()) {
                        ("admin", _) => (true, true),
                        ("viewer", _) => (false, false),
                        (_, Some("manage")) => (true, true),
                        (_, Some("use")) => (true, false),
                        _ => (false, false),
                    };
                    WaitingRun {
                        approvals: crate::run_views::waiting_approvals(&status, &run_state),
                        pending: run_state.get("pending").cloned().unwrap_or(Value::Null),
                        can_decide: may_decide && status == "awaiting_approval",
                        can_cancel: may_cancel,
                        id,
                        agent_id,
                        agent_name,
                        status,
                        task,
                        budget_micros,
                        cost_micros,
                    }
                },
            )
            .collect(),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DecisionRequest {
    /// Ids of the waiting calls to run. Every other waiting call is rejected.
    approve: Vec<String>,
}

async fn decide(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(run_id): Path<String>,
    Json(request): Json<DecisionRequest>,
) -> Result<StatusCode, ApiError> {
    let run = load_run(&state, &run_id).await?;
    if !may_act(&state, &user, &run.agent_id, false).await? {
        return Err(ApiError::forbidden());
    }
    if run.status != "awaiting_approval" {
        return Err(ApiError::conflict(
            "not_waiting",
            "the run is not waiting for approval",
        ));
    }
    if request.approve.len() > MAX_APPROVALS
        || request
            .approve
            .iter()
            .any(|id| !run.pending_ids.contains(id))
    {
        return Err(ApiError::invalid(
            "approve only actions the run is waiting on",
        ));
    }
    record_request(
        &state,
        &user,
        &run_id,
        "decision",
        json!({ "approve": request.approve }),
    )
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BudgetRaise {
    budget_micros: u64,
}

/// Money: administrators only.
async fn raise_budget(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(run_id): Path<String>,
    Json(raise): Json<BudgetRaise>,
) -> Result<StatusCode, ApiError> {
    if user.role != "admin" {
        return Err(ApiError::forbidden());
    }
    let run = load_run(&state, &run_id).await?;
    if run.status != "awaiting_budget" {
        return Err(ApiError::conflict(
            "not_waiting",
            "the run is not waiting for budget",
        ));
    }
    let new_budget = i64::try_from(raise.budget_micros)
        .map_err(|_| ApiError::invalid("the budget is too large"))?;
    if new_budget <= run.budget_micros {
        return Err(ApiError::invalid(
            "the new budget must be higher than the current one",
        ));
    }
    record_request(
        &state,
        &user,
        &run_id,
        "budget",
        json!({ "budget_micros": raise.budget_micros }),
    )
    .await
}

async fn cancel(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(run_id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let run = load_run(&state, &run_id).await?;
    if !may_act(&state, &user, &run.agent_id, true).await? {
        return Err(ApiError::forbidden());
    }
    if !matches!(run.status.as_str(), "awaiting_approval" | "awaiting_budget") {
        return Err(ApiError::conflict(
            "not_waiting",
            "only waiting runs can be cancelled",
        ));
    }
    record_request(&state, &user, &run_id, "cancel", json!({})).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewMessage {
    text: String,
}

/// Statuses in which a run has finished its answer and can take a new
/// message from a person.
pub(crate) const REPLY_STATUSES: [&str; 2] = ["completed", "max_steps"];

/// A person answers the agent: the same run goes on with its history and
/// what is left of its budget. Anyone who may use the agent may answer, as
/// anyone who may use it may start a task.
async fn send_message(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(run_id): Path<String>,
    Json(message): Json<NewMessage>,
) -> Result<StatusCode, ApiError> {
    request_message(
        &state.pool,
        &format!("user:{}", user.id),
        user.id,
        user.role,
        &run_id,
        &message.text,
    )
    .await
}

/// Records a person's new message for a finished run, after the same checks
/// for the web interface and the Telegram bot.
pub(crate) async fn request_message(
    pool: &PgPool,
    actor: &str,
    user_id: i64,
    role: &str,
    run_id: &str,
    text: &str,
) -> Result<StatusCode, ApiError> {
    let run = load_run_from(pool, run_id).await?;
    if !may_act_as(pool, user_id, role, &run.agent_id, false).await? {
        return Err(ApiError::forbidden());
    }
    let archived: bool =
        sqlx::query_scalar("SELECT archived_at IS NOT NULL FROM agents WHERE id = $1")
            .bind(&run.agent_id)
            .fetch_optional(pool)
            .await?
            .unwrap_or(true);
    if archived {
        return Err(ApiError::conflict(
            "agent_archived",
            "the agent is archived and takes no new messages",
        ));
    }
    if !REPLY_STATUSES.contains(&run.status.as_str()) {
        return Err(ApiError::conflict(
            "not_finished",
            "the agent can take a new message once it has answered",
        ));
    }
    let text = clean_task(text)?;
    record_request_as(
        pool,
        actor,
        user_id,
        run_id,
        "message",
        json!({ "text": text }),
    )
    .await
}

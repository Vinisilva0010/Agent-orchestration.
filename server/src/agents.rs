//! The agents people work with: a name and description for each agent id,
//! its model tier, the default budget of one task, and what the agent builder
//! sets: instructions, tools, extra approvals, step limit and how far it may
//! move up in model size. Administrators create, change and archive agents.
//! Everyone else sees only the agents they have a permission for, and never
//! archived ones; an agent they may not see answers "not found", so its
//! existence is not revealed.

use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::get,
};
use protocol::catalog::{TOOL_CATALOG, tool_info};
use serde::{Deserialize, Serialize};

use crate::{
    admin::{actor, require_admin},
    http::{ApiError, AppState, CurrentUser, set_actor},
};

/// US$ 100: the most one task may be given, in millionths of a dollar.
pub(crate) const MAX_TASK_BUDGET_MICROS: i64 = 100_000_000;

const ID_RULE: &str = "agent ids are 1 to 128 letters, digits, '-' or '_'";
const NAME_RULE: &str = "the name is 1 to 100 characters";
const DESCRIPTION_RULE: &str = "the description is at most 500 characters";
const TIER_RULE: &str = "tier must be small, standard or large";
const BUDGET_RULE: &str = "the task budget is more than 0 and at most US$ 100";
const INSTRUCTIONS_RULE: &str = "the instructions are at most 8000 characters";
const TOOLS_RULE: &str = "tools must be names from the tool catalog, each at most once";
const APPROVAL_RULE: &str = "tools that ask for approval must be among the agent's tools";
const STEPS_RULE: &str = "the step limit is 1 to 30";
const ESCALATE_RULE: &str = "the agent may only move up to a larger model than its own";

/// Longest instructions, in characters (the database checks the same).
pub(crate) const MAX_INSTRUCTIONS_CHARS: usize = 8000;
pub(crate) const MAX_STEPS: i32 = 30;
const DEFAULT_STEPS: i32 = 8;

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/agents", get(list_agents).post(create_agent))
        .route("/api/agents/{agent_id}", get(get_agent).patch(update_agent))
        .route("/api/agents/{agent_id}/people", get(list_people))
        .route("/api/tools", get(list_tools))
}

pub(crate) fn valid_agent_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

fn clean_name(name: &str) -> Result<String, ApiError> {
    let name = name.trim();
    if (1..=100).contains(&name.chars().count()) {
        Ok(name.to_string())
    } else {
        Err(ApiError::invalid(NAME_RULE))
    }
}

fn clean_description(description: &str) -> Result<String, ApiError> {
    let description = description.trim();
    if description.chars().count() <= 500 {
        Ok(description.to_string())
    } else {
        Err(ApiError::invalid(DESCRIPTION_RULE))
    }
}

fn check_tier(tier: &str) -> Result<(), ApiError> {
    if matches!(tier, "small" | "standard" | "large") {
        Ok(())
    } else {
        Err(ApiError::invalid(TIER_RULE))
    }
}

fn clean_instructions(instructions: &str) -> Result<String, ApiError> {
    let instructions = instructions.trim();
    if instructions.chars().count() <= MAX_INSTRUCTIONS_CHARS {
        Ok(instructions.to_string())
    } else {
        Err(ApiError::invalid(INSTRUCTIONS_RULE))
    }
}

/// Catalog names only, each once, kept in catalog order so the same set is
/// always stored (and sent to the model) the same way.
fn clean_tools(tools: &[String]) -> Result<Vec<String>, ApiError> {
    for (index, name) in tools.iter().enumerate() {
        if tool_info(name).is_none() || tools[..index].contains(name) {
            return Err(ApiError::invalid(TOOLS_RULE));
        }
    }
    Ok(TOOL_CATALOG
        .iter()
        .filter(|tool| tools.iter().any(|name| name == tool.name))
        .map(|tool| tool.name.to_string())
        .collect())
}

/// Approval names must be among the agent's tools. Irreversible tools always
/// ask, so they are not stored here.
fn clean_approval_tools(approval: &[String], tools: &[String]) -> Result<Vec<String>, ApiError> {
    if approval.iter().any(|name| !tools.contains(name)) {
        return Err(ApiError::invalid(APPROVAL_RULE));
    }
    Ok(tools
        .iter()
        .filter(|name| approval.contains(name))
        .filter(|name| tool_info(name).is_some_and(|tool| !tool.irreversible))
        .cloned()
        .collect())
}

fn check_steps(steps: i32) -> Result<(), ApiError> {
    if (1..=MAX_STEPS).contains(&steps) {
        Ok(())
    } else {
        Err(ApiError::invalid(STEPS_RULE))
    }
}

fn tier_rank(tier: &str) -> u8 {
    match tier {
        "small" => 1,
        "standard" => 2,
        _ => 3,
    }
}

fn check_escalation(tier: &str, escalate_to: Option<&str>) -> Result<(), ApiError> {
    match escalate_to {
        None => Ok(()),
        Some(target) => {
            check_tier(target)?;
            if tier_rank(target) > tier_rank(tier) {
                Ok(())
            } else {
                Err(ApiError::invalid(ESCALATE_RULE))
            }
        }
    }
}

fn check_budget(micros: i64) -> Result<(), ApiError> {
    if (1..=MAX_TASK_BUDGET_MICROS).contains(&micros) {
        Ok(())
    } else {
        Err(ApiError::invalid(BUDGET_RULE))
    }
}

#[derive(Serialize)]
struct AgentSummary {
    id: String,
    display_name: String,
    description: String,
    tier: String,
    task_budget_micros: i64,
    archived: bool,
    /// Tasks waiting for a person: an approval or more budget.
    waiting: i64,
    running: i64,
    /// This month (UTC, as the gateway counts it).
    month_spent_micros: i64,
    month_limit_micros: Option<i64>,
    can_use: bool,
    can_manage: bool,
}

type SummaryRow = (
    String,
    String,
    String,
    String,
    i64,
    bool,
    i64,
    i64,
    i64,
    Option<i64>,
    Option<String>,
);

const SUMMARY_QUERY: &str = "\
    SELECT a.id, a.display_name, a.description, a.tier, a.task_budget_micros, \
           a.archived_at IS NOT NULL, \
           (SELECT count(*) FROM engine_runs r WHERE r.agent_id = a.id \
               AND r.status IN ('awaiting_approval', 'awaiting_budget')), \
           (SELECT count(*) FROM engine_runs r WHERE r.agent_id = a.id AND r.status = 'running'), \
           coalesce((SELECT m.spent_micros FROM monthly_spend m \
               WHERE m.scope = 'agent' AND m.scope_id = a.id \
                 AND m.period = to_char(now() AT TIME ZONE 'UTC', 'YYYY-MM')), 0), \
           (SELECT b.monthly_limit_micros FROM agent_budgets b WHERE b.agent_id = a.id), \
           p.level \
    FROM agents a \
    LEFT JOIN agent_permissions p ON p.agent_id = a.id AND p.user_id = $2 \
    WHERE ($1 OR (p.user_id IS NOT NULL AND a.archived_at IS NULL)) \
      AND ($3::text IS NULL OR a.id = $3) \
    ORDER BY lower(a.display_name), a.id";

async fn visible(
    state: &AppState,
    user: &CurrentUser,
    only: Option<&str>,
) -> Result<Vec<AgentSummary>, ApiError> {
    let rows: Vec<SummaryRow> = sqlx::query_as(SUMMARY_QUERY)
        .bind(user.role == "admin")
        .bind(user.id)
        .bind(only)
        .fetch_all(&state.pool)
        .await?;
    Ok(rows
        .into_iter()
        .map(
            |(
                id,
                display_name,
                description,
                tier,
                task_budget_micros,
                archived,
                waiting,
                running,
                month_spent_micros,
                month_limit_micros,
                level,
            )| {
                let (may_use, can_manage) = match (user.role, level.as_deref()) {
                    ("admin", _) => (true, true),
                    ("viewer", _) => (false, false),
                    (_, Some("manage")) => (true, true),
                    (_, Some("use")) => (true, false),
                    _ => (false, false),
                };
                AgentSummary {
                    id,
                    display_name,
                    description,
                    tier,
                    task_budget_micros,
                    archived,
                    waiting,
                    running,
                    month_spent_micros,
                    month_limit_micros,
                    can_use: may_use && !archived,
                    can_manage,
                }
            },
        )
        .collect())
}

async fn list_agents(
    State(state): State<AppState>,
    user: CurrentUser,
) -> Result<Json<Vec<AgentSummary>>, ApiError> {
    Ok(Json(visible(&state, &user, None).await?))
}

/// What the agent builder set. Shown to everyone who can see the agent, so
/// people know what it was told and what it may do.
#[derive(Serialize)]
struct AgentSettings {
    instructions: String,
    tools: Vec<String>,
    approval_tools: Vec<String>,
    max_steps: i32,
    escalate_to: Option<String>,
}

#[derive(Serialize)]
struct AgentDetail {
    #[serde(flatten)]
    summary: AgentSummary,
    settings: AgentSettings,
}

type SettingsRow = (String, Vec<String>, Vec<String>, i32, Option<String>);
/// tier, tools, approval_tools, escalate_to
type LinkedRow = (String, Vec<String>, Vec<String>, Option<String>);

async fn get_agent(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(agent_id): Path<String>,
) -> Result<Json<AgentDetail>, ApiError> {
    if !valid_agent_id(&agent_id) {
        return Err(ApiError::not_found());
    }
    let summary = visible(&state, &user, Some(&agent_id))
        .await?
        .pop()
        .ok_or_else(ApiError::not_found)?;
    let (instructions, tools, approval_tools, max_steps, escalate_to): SettingsRow =
        sqlx::query_as(
            "SELECT instructions, tools, approval_tools, max_steps, escalate_to \
             FROM agents WHERE id = $1",
        )
        .bind(&agent_id)
        .fetch_one(&state.pool)
        .await?;
    Ok(Json(AgentDetail {
        summary,
        settings: AgentSettings {
            instructions,
            tools,
            approval_tools,
            max_steps,
            escalate_to,
        },
    }))
}

/// One catalog tool, for the agent builder.
#[derive(Serialize)]
struct ToolEntry {
    name: &'static str,
    irreversible: bool,
    needs_sandbox: bool,
}

async fn list_tools(_user: CurrentUser) -> Json<Vec<ToolEntry>> {
    Json(
        TOOL_CATALOG
            .iter()
            .map(|tool| ToolEntry {
                name: tool.name,
                irreversible: tool.irreversible,
                needs_sandbox: tool.needs_sandbox,
            })
            .collect(),
    )
}

/// One active person and what they may do with this agent.
#[derive(Serialize)]
struct PersonAccess {
    id: i64,
    display_name: String,
    email: String,
    role: String,
    /// `use`, `manage`, or none. Administrators manage every agent.
    level: Option<String>,
}

/// Everyone who could be given access to the agent, for administrators.
async fn list_people(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(agent_id): Path<String>,
) -> Result<Json<Vec<PersonAccess>>, ApiError> {
    require_admin(&user)?;
    if !valid_agent_id(&agent_id) {
        return Err(ApiError::not_found());
    }
    let exists: Option<String> = sqlx::query_scalar("SELECT id FROM agents WHERE id = $1")
        .bind(&agent_id)
        .fetch_optional(&state.pool)
        .await?;
    if exists.is_none() {
        return Err(ApiError::not_found());
    }
    let rows: Vec<(i64, String, String, String, Option<String>)> = sqlx::query_as(
        "SELECT u.id, u.display_name, u.email, u.role, p.level \
         FROM users u \
         LEFT JOIN agent_permissions p ON p.user_id = u.id AND p.agent_id = $1 \
         WHERE u.disabled_at IS NULL \
         ORDER BY lower(u.display_name), u.id",
    )
    .bind(&agent_id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(
        rows.into_iter()
            .map(|(id, display_name, email, role, level)| PersonAccess {
                id,
                display_name,
                email,
                role,
                level,
            })
            .collect(),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewAgent {
    id: String,
    display_name: String,
    #[serde(default)]
    description: String,
    tier: Option<String>,
    task_budget_micros: i64,
    #[serde(default)]
    instructions: String,
    #[serde(default)]
    tools: Vec<String>,
    #[serde(default)]
    approval_tools: Vec<String>,
    max_steps: Option<i32>,
    escalate_to: Option<String>,
}

#[derive(Serialize)]
struct Created {
    id: String,
}

async fn create_agent(
    State(state): State<AppState>,
    user: CurrentUser,
    Json(request): Json<NewAgent>,
) -> Result<(StatusCode, Json<Created>), ApiError> {
    require_admin(&user)?;
    if !valid_agent_id(&request.id) {
        return Err(ApiError::invalid(ID_RULE));
    }
    let display_name = clean_name(&request.display_name)?;
    let description = clean_description(&request.description)?;
    let tier = request.tier.unwrap_or_else(|| "standard".to_string());
    check_tier(&tier)?;
    check_budget(request.task_budget_micros)?;
    let instructions = clean_instructions(&request.instructions)?;
    let tools = clean_tools(&request.tools)?;
    let approval_tools = clean_approval_tools(&request.approval_tools, &tools)?;
    let max_steps = request.max_steps.unwrap_or(DEFAULT_STEPS);
    check_steps(max_steps)?;
    check_escalation(&tier, request.escalate_to.as_deref())?;

    let mut tx = state.pool.begin().await?;
    set_actor(&mut tx, &actor(&user)).await?;
    let result = sqlx::query(
        "INSERT INTO agents (id, display_name, description, tier, task_budget_micros, created_by, \
                             instructions, tools, approval_tools, max_steps, escalate_to) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
    )
    .bind(&request.id)
    .bind(display_name)
    .bind(description)
    .bind(tier)
    .bind(request.task_budget_micros)
    .bind(user.id)
    .bind(instructions)
    .bind(tools)
    .bind(approval_tools)
    .bind(max_steps)
    .bind(request.escalate_to)
    .execute(&mut *tx)
    .await;
    match result {
        Ok(_) => {}
        Err(sqlx::Error::Database(error)) if error.is_unique_violation() => {
            return Err(ApiError::conflict(
                "agent_exists",
                "an agent with this id already exists",
            ));
        }
        Err(error) => return Err(error.into()),
    }
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(Created { id: request.id })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AgentChange {
    display_name: Option<String>,
    description: Option<String>,
    tier: Option<String>,
    task_budget_micros: Option<i64>,
    archived: Option<bool>,
    instructions: Option<String>,
    tools: Option<Vec<String>>,
    approval_tools: Option<Vec<String>>,
    max_steps: Option<i32>,
    /// `Some(None)` (JSON null) removes the escalation.
    #[serde(default, deserialize_with = "present")]
    escalate_to: Option<Option<String>>,
}

/// Tells a field sent as null apart from a field not sent.
fn present<'de, D>(deserializer: D) -> Result<Option<Option<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<String>::deserialize(deserializer).map(Some)
}

async fn update_agent(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(agent_id): Path<String>,
    Json(change): Json<AgentChange>,
) -> Result<StatusCode, ApiError> {
    require_admin(&user)?;
    let display_name = change.display_name.as_deref().map(clean_name).transpose()?;
    let description = change
        .description
        .as_deref()
        .map(clean_description)
        .transpose()?;
    if let Some(tier) = &change.tier {
        check_tier(tier)?;
    }
    if let Some(micros) = change.task_budget_micros {
        check_budget(micros)?;
    }
    let instructions = change
        .instructions
        .as_deref()
        .map(clean_instructions)
        .transpose()?;
    if let Some(steps) = change.max_steps {
        check_steps(steps)?;
    }
    if display_name.is_none()
        && description.is_none()
        && change.tier.is_none()
        && change.task_budget_micros.is_none()
        && change.archived.is_none()
        && instructions.is_none()
        && change.tools.is_none()
        && change.approval_tools.is_none()
        && change.max_steps.is_none()
        && change.escalate_to.is_none()
    {
        return Err(ApiError::invalid("nothing to change"));
    }

    let mut tx = state.pool.begin().await?;
    set_actor(&mut tx, &actor(&user)).await?;
    // The rules that tie fields together are checked against the row as it
    // will be, read under a lock so two changes cannot interleave.
    let current: Option<LinkedRow> = sqlx::query_as(
        "SELECT tier, tools, approval_tools, escalate_to FROM agents WHERE id = $1 FOR UPDATE",
    )
    .bind(&agent_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((old_tier, old_tools, old_approval, old_escalate)) = current else {
        return Err(ApiError::not_found());
    };
    let tier = change.tier.clone().unwrap_or(old_tier);
    let tools = match &change.tools {
        Some(tools) => clean_tools(tools)?,
        None => old_tools,
    };
    let approval_tools = match &change.approval_tools {
        Some(approval) => clean_approval_tools(approval, &tools)?,
        // Tools taken away also stop asking for approval.
        None => old_approval
            .into_iter()
            .filter(|name| tools.contains(name))
            .collect(),
    };
    let escalate_to = match change.escalate_to.clone() {
        Some(value) => value,
        None => old_escalate,
    };
    check_escalation(&tier, escalate_to.as_deref())?;

    sqlx::query(
        "UPDATE agents SET \
             display_name = coalesce($2, display_name), \
             description = coalesce($3, description), \
             tier = $4, \
             task_budget_micros = coalesce($5, task_budget_micros), \
             archived_at = CASE WHEN $6::boolean IS NULL THEN archived_at \
                                WHEN $6::boolean THEN coalesce(archived_at, now()) \
                                ELSE NULL END, \
             instructions = coalesce($7, instructions), \
             tools = $8, \
             approval_tools = $9, \
             max_steps = coalesce($10, max_steps), \
             escalate_to = $11, \
             updated_at = now() \
         WHERE id = $1",
    )
    .bind(&agent_id)
    .bind(display_name)
    .bind(description)
    .bind(tier)
    .bind(change.task_budget_micros)
    .bind(change.archived)
    .bind(instructions)
    .bind(tools)
    .bind(approval_tools)
    .bind(change.max_steps)
    .bind(escalate_to)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

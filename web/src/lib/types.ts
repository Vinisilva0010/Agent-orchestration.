/** Shapes returned by the Rust server. Money is in millionths of a dollar. */

export type AgentSummary = {
  id: string;
  display_name: string;
  description: string;
  tier: "small" | "standard" | "large";
  task_budget_micros: number;
  archived: boolean;
  /** Tasks waiting for a person: an approval or more budget. */
  waiting: number;
  running: number;
  month_spent_micros: number;
  month_limit_micros: number | null;
  can_use: boolean;
  can_manage: boolean;
};

/** What the agent builder set. Everyone who can see the agent sees it. */
export type AgentSettings = {
  instructions: string;
  tools: string[];
  approval_tools: string[];
  max_steps: number;
  escalate_to: Tier | null;
};

export type Tier = AgentSummary["tier"];

export type AgentDetail = AgentSummary & { settings: AgentSettings };

/** One tool of the engine's catalog. */
export type ToolEntry = { name: string; irreversible: boolean; needs_sandbox: boolean };

/** An active person and what they may do with one agent. */
export type PersonAccess = {
  id: number;
  display_name: string;
  email: string;
  role: "admin" | "member" | "viewer";
  level: "use" | "manage" | null;
};

export type RunStatus =
  | "queued"
  | "running"
  | "awaiting_approval"
  | "awaiting_budget"
  | "completed"
  | "budget_exceeded"
  | "max_steps"
  | "failed";

export type RunItem = {
  run_id: string | null;
  task_start_id: number | null;
  status: RunStatus;
  task: string;
  requested_by: string | null;
  budget_micros: number;
  cost_micros: number;
  created_at: string;
  updated_at: string;
};

export type Approval = {
  call_id: string;
  tool: string;
  /** Written by the tool's developers. */
  description: string;
  input: unknown;
  irreversible: boolean;
  /** Written by the model: untrusted, shown as text. */
  reason: string;
};

export type Entry = { role: "person" | "agent"; text: string; tools: string[] };

export type ActivityOutcome = "done" | "error" | "rejected" | "waiting" | "started" | "not_run";

export type Activity = {
  call_id: string;
  tool: string;
  outcome: ActivityOutcome;
  result: string | null;
  irreversible: boolean;
  started_at: string | null;
  finished_at: string | null;
};

export type RunDetail = {
  id: string;
  agent_id: string;
  agent_name: string | null;
  status: RunStatus;
  task: string;
  requested_by: string | null;
  budget_micros: number;
  cost_micros: number;
  created_at: string;
  updated_at: string;
  final_text: string;
  error: string | null;
  conversation: Entry[];
  activity: Activity[];
  approvals: Approval[];
  can_decide: boolean;
  can_cancel: boolean;
  can_raise_budget: boolean;
  /** The agent answered and this person may send it a new message. */
  can_reply: boolean;
  /** A message was sent and the agent has not taken it yet. */
  reply_pending: boolean;
};

export type WaitingRun = {
  id: string;
  agent_id: string;
  agent_name: string | null;
  status: "awaiting_approval" | "awaiting_budget";
  task: string;
  budget_micros: number;
  cost_micros: number | null;
  approvals: Approval[];
  can_decide: boolean;
  can_cancel: boolean;
};

export type Usage = {
  limit_micros: number | null;
  spent_micros: number;
  reserved_micros: number;
  /** "2026-11" */
  period: string;
};

export type Person = {
  id: number;
  email: string;
  display_name: string;
  role: "admin" | "member" | "viewer";
  disabled: boolean;
};

export type Grant = { agent_id: string; level: "use" | "manage" };

export type Credential = { provider: string; key_version: number; updated_at_unix: number };

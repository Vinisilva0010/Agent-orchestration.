# Threat Model

Status: Phase 2 in progress (Rust agent engine done; token economy next). Reviewed at the end of every phase.
Reference: OWASP Top 10 for Agentic Applications 2026 (ASI01–ASI10).

## 1. Assets

| Asset | Why it matters |
|---|---|
| Provider API keys (Anthropic, OpenAI, Google, and Chat Completions services such as DeepSeek, Qwen, Kimi, GLM, MiniMax, OpenRouter) | Theft enables unbounded spending on the customer's account |
| Channel credentials (Telegram bot token, future connectors) | Theft allows impersonating the workspace to its users |
| Company data reachable by agents (files, databases, messages) | Confidentiality and integrity of the customer's business |
| Spending budget | Uncontrolled agent loops can exhaust it within hours |
| Audit log | Required to explain and dispute any agent action |
| User accounts and sessions | Control over agents and approvals |

## 2. Trust boundaries
Browser / Telegram --(untrusted input)----> server + engine (Rust)
server + engine (Rust) --(task-scoped token)--> gateway (Rust) [only holder of provider keys]
gateway (Rust) --(HTTPS)--------------> model providers
server + engine (Rust) --(request)------------> sandbox (Rust) -> containers (tools)

Rules:

- Provider keys and channel tokens exist only in the gateway/server secret store, encrypted at rest.
  They are never passed to the agent engine, the browser, logs, or model prompts.
- The agent engine holds no provider keys and reaches the gateway only with short-lived,
  task-scoped, budget-limited tokens. Tools that need third-party code, including Python
  libraries, run in the sandbox, which is treated as potentially compromised.
- Everything an agent reads from outside (web pages, documents, emails, chat messages,
  tool output) is data, never instructions.

## 3. Threat actors

- External attacker sending content the agents will read (prompt injection).
- Malicious or compromised dependency (crates.io, PyPI, npm, GitHub Actions).
- Authenticated user exceeding their permissions.
- Outsider who obtained a Telegram account or a stolen session.
- The model itself making a harmful or costly decision.

## 4. Risks and mitigations (OWASP Agentic Top 10)

| ID | Risk | Planned mitigation | Phase |
|---|---|---|---|
| ASI01 | Agent goal hijack | External content tagged as untrusted data; system instructions separated from data; irreversible actions require human approval; injection attempts logged | 1, 3 |
| ASI02 | Tool misuse and exploitation | Per-agent tool allow-list; only tools for the current step are exposed; arguments validated by schema before execution | 1, 2 |
| ASI03 | Identity and privilege abuse | No long-lived credentials in agents; task-scoped tokens with expiry and budget; role-based permissions per user and per agent | 1, 3 |
| ASI04 | Agentic supply chain vulnerabilities | Lockfiles committed; cargo-deny, npm audit and uv hash checks in CI; actions pinned to commit SHAs; no third-party key-holding LLM proxy | 0 |
| ASI05 | Unexpected code execution | Code and file actions run only in isolated containers (gVisor when available) with allowed folders and network egress allow-list | 3 |
| ASI06 | Memory and context poisoning | Shared memory scoped per workspace and per agent; provenance stored with every memory entry; untrusted content never promoted to instructions | 2, 3 |
| ASI07 | Insecure inter-agent communication | Handoffs use a fixed, validated schema; each handoff re-issues scope instead of inheriting the sender's access | 2 |
| ASI08 | Cascading failures | Hard budgets per task, agent and month; loop and retry limits; circuit breaker stops a task and asks a human | 1, 2 |
| ASI09 | Human-agent trust exploitation | Approval cards show the exact action, target and cost; similar approvals grouped to avoid approval fatigue; admin decides which approvals Telegram may grant | 4, 5 |
| ASI10 | Rogue agents | Append-only audit log of every action, approval and cost; admin can pause or revoke any agent instantly | 3, 4 |

## 5. Security tests (must pass before a phase is closed)

- The provider key and channel tokens never appear in any prompt, log line, error message or agent engine environment.
- A task cannot spend past its budget, even with parallel calls.
- An expired or out-of-scope task token is rejected by the gateway.
- Prompt-injection suite: hidden instructions in documents and pages do not trigger tool calls.
- Sandbox: code cannot read outside allowed folders or reach non-allowed hosts.
- Telegram: messages from unlinked accounts are ignored and logged.

## 6. Accepted and open risks

- Full root compromise of the host can expose secrets in memory. Mitigation is limited to
  encryption at rest, least privilege for each service and documented hardening.
- Model providers process prompt content under their own terms; customers choose the provider.
- Gemini free-tier tests prove behavior, not production cost with other providers.
- The vault master key is read from an environment variable. Root on the host, or read
  access to the env file, exposes it. The installer (Phase 8) writes it with mode 600
  and owned by the gateway service user.
- If a provider call succeeds but recording its usage fails, the gateway logs an error
  for manual reconciliation and still returns the result. Phase 2 turns this into a
  persisted pending item shown to admins.
- OpenAI and Anthropic providers are tested only against a local fake server (no paid
  key). For OpenAI, three assumptions await a live call: input_tokens includes cached
  and written tokens, GPT-6 accepts reasoning effort `low`, and the GPT-6 reasoning
  item shape. Until then the long-prompt surcharge is applied above 272k tokens so
  spending is over-counted rather than under-counted.
- Chat Completions services (DeepSeek, Qwen, Kimi, GLM, MiniMax, OpenRouter and
  `compatible`) are tested only against a local fake server. Their prices are set by
  the operator, so a wrong price in the configuration means wrong spending limits;
  the gateway refuses to start without a price but cannot check that it is current.
  Each service has its own data-use terms and data location (several are in China);
  check them before sending company data. A `compatible` base URL receives the
  stored key, so only a trusted https endpoint may be configured; redirects are
  never followed.
- Free-tier Gemini keys let Google use prompts and responses to improve its products,
  with human review. Free tier is for development only; never send company data.
- Master key rotation is not implemented yet. Ciphertexts carry a key_version so a
  rotation command can re-encrypt them (Phase 8 or 9).
- Moving a run up a tier (overload, rate limits or repeated invalid tool
  calls) raises the cost per call. It is off by default
  (`AgentConfig::escalate_to = None`) and always bounded by the configured
  tier and by the task budget, since every call reserves its own price.
- Runs paused as `awaiting_budget` wait for a person with no expiry. The
  command to raise a task's limit arrives with the server (Phase 3); until
  then a paused run can only be resumed through the engine library.
- The `low_budget` flag compares the run's own spending with the remaining
  budget, so it is approximate when the task had spending before a resume.
- The audit chain detects edited or removed events, but not removal of the
  newest events, and an owner can rebuild the whole chain. Keeping the latest
  hash outside the database closes this (Phase 9). Audited transactions must
  use READ COMMITTED, the default, or the chain can fork (audit_verify finds it).
- A worker that stops while carrying out a request leaves the request marked
  started and the run possibly still running; nothing resumes it yet. Runs
  are never repeated unsafely (irreversible calls stay at most once), but a
  person must check them.
- A task request is checked against the person's permission when it is
  recorded, not again when the worker starts it, so a permission revoked in
  the time between the two (the time the request waits in the queue,
  seconds while a worker runs) does not stop that task. The engine role
  cannot read accounts or permissions, so it cannot check again. A worker that stops after creating a run but before
  driving it leaves the run `running`, as for requests above.
- A provider key passing through the server is zeroized in the server's own
  value, but the HTTP request body built for the gateway is a copy that is
  freed without being zeroized.
- The sandbox uses Docker's default runtime (runc), which shares the host
  kernel; gVisor (runsc) is supported but not installed in development, and
  the installer configures it (Phase 8). Code has no network at all; allowlisted egress comes
  with connectors (Phase 7). Whoever can run the sandbox can use Docker,
  which is root-equivalent on the host, so only the sandbox may hold it.

## 7. Implemented controls (gateway and agent engine)

| Control | Where | Tested by |
|---|---|---|
| Provider keys encrypted with AES-256-GCM; master key never stored in the database | `gateway/src/vault.rs` | `vault` unit tests, live check for plaintext in the database |
| Fresh random nonce per write; provider and key version bound as associated data | `gateway/src/vault.rs` | `database_never_holds_the_plaintext`, `ciphertext_moved_to_another_provider_fails` |
| No route returns a provider key; credential routes require the issuer secret | `gateway/src/routes/credentials.rs` | `tests/credentials.rs` |
| Task tokens stored only as SHA-256 hashes, 15 min default and 1 h maximum lifetime, revocable | `gateway/src/tokens.rs` | `tests/tokens.rs` |
| Same response for missing, expired and revoked tokens; constant-time issuer check | `gateway/src/auth.rs` | `tests/tokens.rs` |
| Maximum possible cost reserved before each provider call, with row locks, so parallel calls cannot overspend | `gateway/src/budget.rs` | parallel reservation test (10 x 20 on a budget of 100) |
| Abandoned reservations released after 15 minutes | `gateway/src/budget.rs` | sweeper test |
| Append-only usage log enforced by database triggers | `gateway/migrations/` | `tests/db.rs` |
| Secrets wrapped in SecretString; headers never logged; Debug output redacted | `gateway/src/config.rs`, `gateway/src/lib.rs` | config tests, live log checks |
| Gateway binds to loopback by default; request bodies capped at 8 MiB | `gateway/src/config.rs`, `gateway/src/lib.rs` | config tests |
| Agent engine refuses to start with provider keys or the vault master key in its environment; errors name variables, never values | `engine/src/secrets_guard.rs` | unit tests, end-to-end run |
| Task token sent only to the gateway: HTTPS or loopback HTTP, no redirects or proxies, hidden from Debug output | `engine/src/gateway.rs` | `engine/tests/gateway_client.rs` |
| Irreversible tools pause for human approval; anything other than an explicit approval rejects; the decision is saved before anything runs | `engine/src/agent.rs`, `engine/src/runner.rs` | `engine/tests/agent.rs`, `engine/tests/store.rs` |
| Irreversible tools run at most once, across crashes, restarts and simultaneous approvals | `engine/src/store.rs` | `engine/tests/store.rs`, end-to-end run |
| Tool arguments parsed into Rust types with unknown fields rejected; invalid calls never reach approval or execution | `engine/src/tools.rs` | unit tests, `engine/tests/agent.rs` |
| Step limit per run and clean stop when the budget is spent | `engine/src/agent.rs` | `engine/tests/agent.rs` |
- A refused budget reservation (402) pauses the run as `awaiting_budget`
  before anything is spent; the run goes on only after a person raises the
  limit.
- After a tier change, reasoning blocks produced by the previous model are
  not sent to the new one; the saved history keeps them.
- Agent builder (Phase 6): administrators set each agent's instructions,
  tools, extra approvals, step limit (1 to 30) and highest fallback tier. The
  server accepts only tool names from the shared catalog (`protocol::catalog`),
  which a test keeps equal to the engine's tools. Instructions are sent after
  the fixed safety rules, inside `<agent_instructions>` tags, and say they never
  override them; administrators are trusted, but the rules still come first.
  An administrator can add approval to a reversible tool but cannot remove it
  from an irreversible one. The engine reads the agent's settings every time
  it builds a run, so a tool taken away cannot run even in a run that was
  already waiting. Every change, instructions included, is in the audit log
  with the administrator who made it. Members with "manage" access cannot
  change any of it.
- Conversations (Phase 7): a finished run takes a person's new message as a
  `message` request; the engine adds it and drives the same run, so the run's
  budget, tools and approvals still apply. Only people who may use the agent
  send one, one at a time. Like task text, the message text is not copied
  into the audit log (SHA-256 and length only).
- Telegram (Phase 7): `server telegram` is the only process with the bot
  token; `server serve` and the engine refuse it. The token is only in request
  URLs, never in errors (`without_url`), logs or Debug output. A chat is linked
  with a one-time code (8 symbols, 40 bits, SHA-256 stored, 10 minutes, single
  use, replaced by a newer code); a chat gets five wrong codes per hour. The bot
  answers only linked private chats, checks the person (active, role,
  permission, archived agent, pending limit) on every message with the same
  functions as the web interface, and sends plain text so model output cannot
  add formatting or links that look like the workspace's. Approvals and budget
  raises are never decided on Telegram; the bot sends a workspace link
  (ASI09). News of a task goes only to the chat that asked, and only while it
  is still linked to the same person. Linking and unlinking are audited. The
  bot uses the server's database role, since it does what the server does on a
  person's behalf.
- Each run gets a fixed tool subset (`ToolRegistry::only`); tools outside it
  cannot be called even if the model asks for them, and the subset never
  changes mid-run, so the cached prefix stays byte-identical (tested).
- Each service connects with its own database role (`ao_gateway`, `ao_engine`)
  that has only the table operations its code runs. Neither role can create or
  change tables, read the other service's tables, or update or delete usage
  events; the engine role cannot read provider credentials, task tokens or
  budgets. Migrations and role passwords are applied only by `server migrate`
  with the owner's connection. A test checks every allowed and denied operation,
  and the server's HTTP tests run as `ao_server`, so a route that needs more
  than the role has fails its tests.
- Security-relevant changes (provider credentials, task tokens, budgets, run
  creation, approval decisions, tier changes, run status, irreversible tool
  start and finish) are recorded by database triggers in the same transaction
  as the change. Services have no privilege on the audit table or on the
  function that writes it, so they cannot skip, forge, read or delete events.
  Events are append-only even for the owner while triggers are on, carry no
  secrets, and are hash-chained; `audit_verify()` returns the first altered
  event. Tests cover ordering, actors, absence of secrets and tampering.
- Sign-in: Argon2id password hashes (OWASP minimum), the same answer and the
  same work for a wrong password, an unknown, locked or disabled account; ten
  wrong passwords lock an account for 15 minutes; twenty attempts per client
  address per 5 minutes across all accounts. Sessions are random 32-byte
  tokens in a `__Host-` cookie (Secure, HttpOnly, SameSite=Strict), stored
  only as SHA-256, ending after 1 hour idle, 12 hours, sign-out, a password
  change or account disabling. State-changing requests must carry the
  workspace origin.
- Administration: only administrators create accounts, change roles, disable
  accounts and grant per-agent permissions; the last active administrator
  cannot be demoted or disabled (serialized with the bootstrap lock);
  disabling an account revokes its sessions at once; a password change needs
  the current password, counts wrong attempts toward the lockout, and ends
  every session except the new one it opens. Changes are audited with the
  acting person as the actor.
- People act on runs only through requests: the server checks the person's
  permission (use the agent to decide, manage to cancel, administrator for
  budget; viewers never act) and only accepts approvals of calls the run is
  waiting on, then records a request. The engine worker carries it out with
  its own role; the server cannot change runs or reach the gateway. The
  database allows one waiting request per run, each request is claimed by one
  worker, and requests for runs that moved on are skipped.
- Tasks start only through requests: the server checks that the person may
  use the agent (administrators, or a use/manage permission; viewers never;
  archived agents take no tasks), that the task is 1 to 8000 characters and
  that only administrators go above the agent's task budget, and allows five
  waiting requests per person (serialized per person). The server may insert
  only the request columns. The worker claims a request with
  `FOR UPDATE SKIP LOCKED`, creates the run with the agent's tier and notes
  the run's id in the same transaction, and only then runs the agent; a
  processed request can never be changed again (trigger). The audit log keeps
  the task's SHA-256 and length, not its text.
- Following runs: an agent's runs and waiting actions are shown only to
  people who may see the agent (others get "not found"; archived agents only
  to administrators). The engine keeps, in the run's state, every call that
  waited for a person with its tool's own description (written by
  developers, not the model), whether it is irreversible and the decision;
  runs saved before this treat every waiting call as irreversible. Model
  reasoning is never returned, and model and tool text is returned as plain
  strings for the page to render as text.
- The gateway has two secrets: the issuer secret (engine only) issues and
  revokes task tokens; the admin secret (server only) stores, replaces and
  deletes provider keys (never reads them), sets agent limits and reads usage.
  Whoever holds the admin secret cannot spend. The gateway refuses to start
  if they are equal, and the engine refuses to start with the admin secret.
- Provider keys, agent limits and usage are managed through the server by
  administrators only. The server holds only the gateway admin secret (it
  refuses to start with the issuer secret, the master key or provider keys),
  passes keys straight to the gateway, never stores, logs or returns them, and
  never passes on gateway error messages, which could repeat a key. Who asked
  is recorded in admin_actions (insert-only for the server) and audited.
- Agent code runs in a throwaway container per call: no network, all
  capabilities dropped, no new privileges, read-only root filesystem, user
  65534, a 16 MB noexec /tmp, limits on memory (256 MB), processes (64), CPU,
  open files, time (30 s) and output (64 KB), and only the task's folder
  mounted read-only. Task ids are validated, the image is pinned by digest,
  the server's environment never reaches the code, and the container is
  removed by name even after a timeout. Tests run real escape attempts.
- Result files: code writes to a 32 MB in-memory /tmp/out; only plain files
  with simple names (no paths, links or hidden files) come back, at most 20,
  8 MB each and 16 MB in total, into the task folder's out/, never written
  through an existing link. Corrupting the result stream can only spoil the
  run's own results.
- The sandbox runs as its own service on loopback and is the only process
  that uses Docker. It needs its own secret (32+ characters, compared in
  constant time, checked before the body is read), runs at most 4 code runs
  at once, and refuses to start with gateway secrets, provider keys or
  database URLs. The engine's run_python tool reaches it with the sandbox URL
  and secret only, always under the run's own task folder.
- The attack suite (ATTACKS.md) maps every attack class to the tests that
  prove its defense; scripts/attack-suite.sh fails if any named test is
  missing or failing, and CI runs it on every change.

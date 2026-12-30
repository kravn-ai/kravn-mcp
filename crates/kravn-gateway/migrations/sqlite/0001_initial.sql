-- Esquema inicial: el estado final de las migraciones Knex de apps/gateway/src/db/migrations.ts.
-- Mismas tablas, columnas, índices y nombres. IF NOT EXISTS deja abrir una base creada por el gateway TS.

CREATE TABLE IF NOT EXISTS users (
  id varchar(64),
  email varchar(191) not null,
  name varchar(255) not null default '',
  role varchar(32) not null default 'viewer',
  password_hash text not null,
  created_at varchar(40) not null,
  updated_at varchar(40) not null,
  disabled integer not null default '0',
  primary key (id)
);
CREATE UNIQUE INDEX IF NOT EXISTS users_email_unique on users (email);
CREATE TABLE IF NOT EXISTS settings (
  id varchar(64),
  data text not null,
  updated_at varchar(40) not null,
  primary key (id)
);
CREATE TABLE IF NOT EXISTS servers (
  id varchar(64),
  name varchar(255) not null,
  slug varchar(191) not null,
  description text not null,
  transport varchar(32) not null,
  url text not null,
  command text not null,
  args text not null,
  env text not null,
  headers text not null,
  auth_type varchar(32) not null default 'none',
  auth_value text not null,
  enabled integer not null default '1',
  status varchar(32) not null default 'unknown',
  last_error text not null,
  last_seen_at varchar(40) null,
  created_at varchar(40) not null,
  updated_at varchar(40) not null,
  tls_ca text null,
  tls_client_cert text null,
  tls_client_key text null,
  plugin_config text null,
  primary key (id)
);
CREATE UNIQUE INDEX IF NOT EXISTS servers_slug_unique on servers (slug);
CREATE TABLE IF NOT EXISTS tools (
  id varchar(64),
  server_id varchar(64) not null,
  name varchar(255) not null,
  description text not null,
  input_schema text not null,
  enabled integer not null default '1',
  created_at varchar(40) not null,
  updated_at varchar(40) not null,
  primary key (id)
);
CREATE INDEX IF NOT EXISTS tools_server_id_index on tools (server_id);
CREATE TABLE IF NOT EXISTS resources (
  id varchar(64),
  server_id varchar(64) not null,
  uri text not null,
  name varchar(255) not null default '',
  description text not null,
  mime_type varchar(191) not null default '',
  enabled integer not null default '1',
  created_at varchar(40) not null,
  updated_at varchar(40) not null,
  primary key (id)
);
CREATE INDEX IF NOT EXISTS resources_server_id_index on resources (server_id);
CREATE TABLE IF NOT EXISTS prompts (
  id varchar(64),
  server_id varchar(64) not null,
  name varchar(255) not null,
  description text not null,
  arguments text not null,
  enabled integer not null default '1',
  created_at varchar(40) not null,
  updated_at varchar(40) not null,
  primary key (id)
);
CREATE INDEX IF NOT EXISTS prompts_server_id_index on prompts (server_id);
CREATE TABLE IF NOT EXISTS virtual_servers (
  id varchar(64),
  name varchar(255) not null,
  slug varchar(191) not null,
  description text not null,
  tool_ids text not null,
  resource_ids text not null,
  prompt_ids text not null,
  access varchar(32) not null default 'authenticated',
  allowed_roles text not null,
  allowed_teams text not null,
  enabled integer not null default '1',
  created_at varchar(40) not null,
  updated_at varchar(40) not null,
  primary key (id)
);
CREATE UNIQUE INDEX IF NOT EXISTS virtual_servers_slug_unique on virtual_servers (slug);
CREATE TABLE IF NOT EXISTS token_revocations (
  jti varchar(191),
  revoked_at varchar(40) not null,
  primary key (jti)
);
CREATE TABLE IF NOT EXISTS teams (
  id varchar(64),
  name varchar(255) not null,
  slug varchar(191) not null,
  description text not null,
  created_at varchar(40) not null,
  updated_at varchar(40) not null,
  primary key (id)
);
CREATE UNIQUE INDEX IF NOT EXISTS teams_slug_unique on teams (slug);
CREATE TABLE IF NOT EXISTS team_members (
  team_id varchar(64) not null,
  user_id varchar(64) not null,
  role varchar(32) not null default 'member',
  joined_at varchar(40) not null,
  primary key (team_id, user_id)
);
CREATE INDEX IF NOT EXISTS team_members_user_id_index on team_members (user_id);
CREATE TABLE IF NOT EXISTS local_prompts (
  id varchar(64),
  name varchar(191) not null,
  slug varchar(191) not null,
  description text not null,
  template text not null,
  arguments text not null,
  role varchar(32) not null default 'user',
  enabled integer not null default '1',
  version integer not null default '1',
  created_at varchar(40) not null,
  updated_at varchar(40) not null,
  primary key (id)
);
CREATE UNIQUE INDEX IF NOT EXISTS local_prompts_name_unique on local_prompts (name);
CREATE TABLE IF NOT EXISTS chat_projects (
  id varchar(64),
  user_id varchar(64) not null,
  name varchar(255) not null,
  created_at varchar(40) not null,
  updated_at varchar(40) not null,
  instructions text null,
  tool_ids text null,
  default_model varchar(255) null,
  primary key (id)
);
CREATE INDEX IF NOT EXISTS chat_projects_user_id_index on chat_projects (user_id);
CREATE TABLE IF NOT EXISTS chat_conversations (
  id varchar(64),
  user_id varchar(64) not null,
  project_id varchar(64) null,
  title varchar(255) not null default 'New chat',
  provider_id varchar(64) not null default '',
  model varchar(191) not null default '',
  vserver_slug varchar(191) not null default '',
  created_at varchar(40) not null,
  updated_at varchar(40) not null,
  tags text null,
  assistant_id varchar(255) null,
  pinned integer not null default '0',
  archived integer not null default '0',
  web_search integer not null default '0',
  agent_id varchar(255) null,
  automation_id varchar(64) null,
  tool_ids text null,
  primary key (id)
);
CREATE INDEX IF NOT EXISTS chat_conversations_user_id_index on chat_conversations (user_id);
CREATE TABLE IF NOT EXISTS chat_messages (
  id varchar(64),
  conversation_id varchar(64) not null,
  role varchar(32) not null,
  content text not null,
  created_at varchar(40) not null,
  model_content text null,
  primary key (id)
);
CREATE INDEX IF NOT EXISTS chat_messages_conversation_id_index on chat_messages (conversation_id);
CREATE TABLE IF NOT EXISTS llm_providers (
  id varchar(64),
  name varchar(255) not null,
  type varchar(32) not null,
  base_url text not null,
  api_key text not null,
  default_model varchar(191) not null default '',
  models text not null,
  enabled integer not null default '1',
  status varchar(32) not null default 'unknown',
  last_error text not null,
  last_tested_at varchar(40) null,
  created_at varchar(40) not null,
  updated_at varchar(40) not null,
  primary key (id)
);
CREATE TABLE IF NOT EXISTS plugins (
  id varchar(64),
  type varchar(32) not null,
  name varchar(255) not null,
  version varchar(32) not null default '0.1.0',
  description text not null,
  author varchar(255) not null default '',
  priority integer not null default '100',
  source text not null,
  code text not null,
  manifest text not null,
  config text not null,
  enabled integer not null default '0',
  error text not null,
  installed_at varchar(40) not null,
  updated_at varchar(40) not null,
  primary key (id)
);
CREATE TABLE IF NOT EXISTS chat_project_documents (
  id varchar(64),
  project_id varchar(64) not null,
  user_id varchar(64) not null,
  name varchar(200) not null,
  content text not null,
  created_at varchar(40) not null,
  updated_at varchar(40) not null,
  primary key (id)
);
CREATE INDEX IF NOT EXISTS chat_project_documents_project_id_index on chat_project_documents (project_id);
CREATE TABLE IF NOT EXISTS chat_attachments (
  id varchar(64),
  conversation_id varchar(64) not null,
  message_id varchar(64) null,
  user_id varchar(64) not null,
  name varchar(255) not null,
  mime varchar(191) not null,
  size integer not null,
  kind varchar(32) not null,
  extracted_text text not null,
  data_b64 text not null,
  created_at varchar(40) not null,
  primary key (id)
);
CREATE INDEX IF NOT EXISTS chat_attachments_conversation_id_index on chat_attachments (conversation_id);
CREATE INDEX IF NOT EXISTS chat_attachments_message_id_index on chat_attachments (message_id);
CREATE TABLE IF NOT EXISTS oauth_clients (
  id varchar(64),
  name varchar(255) not null default '',
  redirect_uris text not null,
  grant_types text not null,
  scope text not null,
  token_endpoint_auth_method varchar(32) not null default 'none',
  created_at varchar(40) not null,
  primary key (id)
);
CREATE TABLE IF NOT EXISTS oauth_auth_codes (
  code varchar(191),
  client_id varchar(64) not null,
  user_id varchar(64) not null,
  redirect_uri text not null,
  code_challenge varchar(191) not null,
  code_challenge_method varchar(16) not null default 'S256',
  scope text not null,
  resource text not null,
  expires_at varchar(40) not null,
  created_at varchar(40) not null,
  primary key (code)
);
CREATE TABLE IF NOT EXISTS oauth_refresh_tokens (
  id varchar(64),
  token_hash varchar(191) not null,
  client_id varchar(64) not null,
  user_id varchar(64) not null,
  scope text not null,
  expires_at varchar(40) not null,
  created_at varchar(40) not null,
  primary key (id)
);
CREATE UNIQUE INDEX IF NOT EXISTS oauth_refresh_tokens_token_hash_unique on oauth_refresh_tokens (token_hash);
CREATE INDEX IF NOT EXISTS oauth_refresh_tokens_user_id_index on oauth_refresh_tokens (user_id);
CREATE TABLE IF NOT EXISTS oauth_pending (
  id varchar(64),
  client_id varchar(64) not null,
  redirect_uri text not null,
  code_challenge varchar(191) not null,
  code_challenge_method varchar(16) not null default 'S256',
  scope text not null,
  state text not null,
  resource text not null,
  binding_hash varchar(191) not null default '',
  expires_at varchar(40) not null,
  created_at varchar(40) not null,
  primary key (id)
);
CREATE TABLE IF NOT EXISTS team_server_tools (
  team_id varchar(64) not null,
  virtual_server_id varchar(64) not null,
  tool_id varchar(64) not null,
  primary key (team_id, virtual_server_id, tool_id)
);
CREATE INDEX IF NOT EXISTS team_server_tools_team_id_virtual_server_id_index on team_server_tools (team_id, virtual_server_id);
CREATE TABLE IF NOT EXISTS pipeline_steps (
  scope varchar(64) not null default 'global',
  hook_point varchar(48) not null,
  plugin_id varchar(64) not null,
  position integer not null default '0',
  enabled integer not null default '1',
  primary key (scope, hook_point, plugin_id)
);
CREATE INDEX IF NOT EXISTS pipeline_steps_new_scope_hook_point_index on pipeline_steps (scope, hook_point);
CREATE TABLE IF NOT EXISTS audit_log (
  seq integer not null primary key autoincrement,
  id varchar(64) not null,
  ts varchar(40) not null,
  category varchar(32) not null,
  action varchar(191) not null,
  actor_id varchar(64),
  actor_email varchar(255),
  actor_role varchar(32),
  resource_type varchar(64),
  resource_id varchar(191),
  outcome varchar(16) not null,
  ip varchar(64),
  details text,
  prev_hash varchar(64) not null,
  hash varchar(64) not null
);
CREATE UNIQUE INDEX IF NOT EXISTS audit_log_id_unique on audit_log (id);
CREATE INDEX IF NOT EXISTS audit_log_ts_index on audit_log (ts);
CREATE INDEX IF NOT EXISTS audit_log_category_index on audit_log (category);
CREATE INDEX IF NOT EXISTS audit_log_actor_id_index on audit_log (actor_id);
CREATE TABLE IF NOT EXISTS app_keyring (
  id varchar(32),
  provider varchar(32) not null,
  wrapped_dek text not null,
  created_at varchar(40) not null,
  primary key (id)
);
CREATE TABLE IF NOT EXISTS server_oauth (
  server_id varchar(64),
  auth_server_url text not null,
  metadata text not null,
  client_info_enc text not null,
  resource text not null,
  scope text not null,
  access_token_enc text not null,
  refresh_token_enc text not null,
  expires_at varchar(40) not null default '',
  created_at varchar(40) not null,
  updated_at varchar(40) not null,
  operator_config_enc text null,
  primary key (server_id)
);
CREATE TABLE IF NOT EXISTS server_oauth_pending (
  state varchar(191),
  server_id varchar(64) not null,
  code_verifier text not null,
  redirect_uri text not null,
  expires_at varchar(40) not null,
  created_at varchar(40) not null,
  primary key (state)
);
CREATE TABLE IF NOT EXISTS sessions (
  jti varchar(64) not null,
  user_id varchar(64) not null,
  created_at varchar(40) not null,
  last_seen_at varchar(40) not null,
  expires_at varchar(40) not null,
  revoked integer not null default '0',
  ip varchar(64),
  user_agent text
);
CREATE UNIQUE INDEX IF NOT EXISTS sessions_jti_unique on sessions (jti);
CREATE INDEX IF NOT EXISTS sessions_user_id_index on sessions (user_id);
CREATE TABLE IF NOT EXISTS tool_fingerprints (
  id varchar(64) not null,
  server_id varchar(64) not null,
  tool_name varchar(191) not null,
  approved_hash varchar(64) not null,
  approved_desc text,
  approved_at varchar(40) not null,
  approved_by varchar(191) not null,
  pending_hash varchar(64),
  pending_desc text,
  status varchar(16) not null default 'approved',
  first_seen_at varchar(40) not null,
  updated_at varchar(40) not null
);
CREATE UNIQUE INDEX IF NOT EXISTS tool_fingerprints_id_unique on tool_fingerprints (id);
CREATE INDEX IF NOT EXISTS tool_fingerprints_server_id_index on tool_fingerprints (server_id);
CREATE INDEX IF NOT EXISTS tool_fingerprints_status_index on tool_fingerprints (status);
CREATE TABLE IF NOT EXISTS tool_approvals (
  id varchar(64) not null,
  server_id varchar(64) not null,
  server_name varchar(191) not null default '',
  tool_name varchar(191) not null,
  mcp_endpoint_id varchar(64),
  actor_id varchar(64),
  actor_email varchar(191),
  args_preview text,
  status varchar(16) not null default 'pending',
  reason text,
  resolved_by varchar(191),
  created_at varchar(40) not null,
  resolved_at varchar(40)
);
CREATE UNIQUE INDEX IF NOT EXISTS tool_approvals_id_unique on tool_approvals (id);
CREATE INDEX IF NOT EXISTS tool_approvals_status_index on tool_approvals (status);
CREATE INDEX IF NOT EXISTS tool_approvals_created_at_index on tool_approvals (created_at);
CREATE TABLE IF NOT EXISTS usage_counters (
  period_key varchar(16) not null,
  scope_type varchar(16) not null,
  scope_id varchar(64) not null default '',
  calls integer not null default '0',
  input_tokens bigint not null default '0',
  output_tokens bigint not null default '0',
  updated_at varchar(40) not null,
  primary key (period_key, scope_type, scope_id)
);
CREATE TABLE IF NOT EXISTS chat_project_members (
  project_id varchar(255) not null,
  user_id varchar(255) not null,
  role varchar(255) not null,
  created_at varchar(255) not null,
  primary key (project_id, user_id)
);
CREATE INDEX IF NOT EXISTS chat_project_members_user_id_index on chat_project_members (user_id);
CREATE TABLE IF NOT EXISTS chat_automations (
  id varchar(255),
  user_id varchar(255) not null,
  name varchar(255) not null,
  prompt text not null,
  provider_id varchar(255) not null,
  model varchar(255) not null,
  vserver_slug varchar(255) not null default '',
  project_id varchar(255) null,
  kind varchar(255) not null,
  cron varchar(255) not null default '',
  run_at varchar(255) not null default '',
  timezone varchar(255) not null default 'UTC',
  enabled boolean not null default '1',
  next_run_at varchar(255) null,
  last_run_at varchar(255) null,
  last_status varchar(255) null,
  last_error text null,
  last_conversation_id varchar(255) null,
  created_at varchar(255) not null,
  updated_at varchar(255) not null,
  agent_id varchar(255) null,
  event_token varchar(64) null,
  event_auth varchar(16) not null default 'none',
  event_secret text null,
  payload_template text null,
  event_filter text null,
  max_runs_per_hour integer not null default '60',
  history_limit integer not null default '10',
  memory_enabled boolean not null default '0',
  tool_ids text null,
  primary key (id)
);
CREATE INDEX IF NOT EXISTS chat_schedules_user_id_index on chat_automations (user_id);
CREATE INDEX IF NOT EXISTS chat_schedules_next_run_at_index on chat_automations (next_run_at);
CREATE TABLE IF NOT EXISTS chat_user_prompts (
  id varchar(255),
  user_id varchar(255) not null,
  name varchar(255) not null,
  content text not null,
  created_at varchar(255) not null,
  updated_at varchar(255) not null,
  primary key (id)
);
CREATE INDEX IF NOT EXISTS chat_user_prompts_user_id_index on chat_user_prompts (user_id);
CREATE TABLE IF NOT EXISTS chat_memory (
  id varchar(255),
  user_id varchar(255) not null,
  content text not null,
  created_at varchar(255) not null,
  updated_at varchar(255) not null,
  primary key (id)
);
CREATE INDEX IF NOT EXISTS chat_memory_user_id_index on chat_memory (user_id);
CREATE TABLE IF NOT EXISTS chat_assistants (
  id varchar(255),
  user_id varchar(255) not null,
  name varchar(255) not null,
  instructions text not null,
  provider_id varchar(255) not null default '',
  model varchar(255) not null default '',
  vserver_slug varchar(255) not null default '',
  created_at varchar(255) not null,
  updated_at varchar(255) not null,
  primary key (id)
);
CREATE INDEX IF NOT EXISTS chat_assistants_user_id_index on chat_assistants (user_id);
CREATE TABLE IF NOT EXISTS chat_agents (
  id varchar(255),
  name varchar(255) not null,
  description varchar(500) not null default '',
  instructions text not null,
  provider_id varchar(255) not null default '',
  model varchar(255) not null default '',
  tool_ids text null,
  access varchar(255) not null default 'restricted',
  allowed_teams text null,
  allowed_users text null,
  enabled boolean not null default '1',
  created_at varchar(255) not null,
  updated_at varchar(255) not null,
  primary key (id)
);
CREATE INDEX IF NOT EXISTS audit_log_category_seq_idx on audit_log (category, seq);
CREATE INDEX IF NOT EXISTS audit_log_resource_type_seq_idx on audit_log (resource_type, seq);
CREATE INDEX IF NOT EXISTS audit_log_resource_id_idx on audit_log (resource_id);
CREATE TABLE IF NOT EXISTS a2a_tasks (
  id varchar(64),
  context_id varchar(64) not null,
  skill_id varchar(191) not null,
  skill_kind varchar(16) not null,
  actor_id varchar(64) null,
  actor_email varchar(191) null,
  state varchar(32) not null,
  input_message text not null,
  status_message text null,
  artifacts text null,
  history text null,
  error text null,
  conversation_id varchar(64) null,
  created_at varchar(40) not null,
  updated_at varchar(40) not null,
  primary key (id)
);
CREATE INDEX IF NOT EXISTS a2a_tasks_context_id_index on a2a_tasks (context_id);
CREATE INDEX IF NOT EXISTS a2a_tasks_state_index on a2a_tasks (state);
CREATE INDEX IF NOT EXISTS a2a_tasks_created_at_index on a2a_tasks (created_at);
CREATE TABLE IF NOT EXISTS a2a_push_configs (
  id varchar(64),
  task_id varchar(64) not null,
  url text not null,
  token_enc text null,
  created_at varchar(40) not null,
  primary key (id)
);
CREATE INDEX IF NOT EXISTS a2a_push_configs_task_id_index on a2a_push_configs (task_id);
CREATE INDEX IF NOT EXISTS chat_automations_event_token_index on chat_automations (event_token);
CREATE TABLE IF NOT EXISTS chat_automation_runs (
  id varchar(255),
  automation_id varchar(255) not null,
  user_id varchar(255) not null,
  trigger varchar(255) not null,
  status varchar(255) not null,
  error text null,
  conversation_id varchar(255) null,
  started_at varchar(255) not null,
  finished_at varchar(255) null,
  summary text null,
  primary key (id)
);
CREATE INDEX IF NOT EXISTS chat_automation_runs_automation_id_started_at_index on chat_automation_runs (automation_id, started_at);
CREATE TABLE IF NOT EXISTS chat_automation_deliveries (
  id varchar(255),
  automation_id varchar(255) not null,
  user_id varchar(255) not null,
  received_at varchar(255) not null,
  outcome varchar(255) not null,
  reason text null,
  payload text null,
  truncated boolean not null default '0',
  primary key (id)
);
CREATE INDEX IF NOT EXISTS chat_automation_deliveries_automation_id_received_at_index on chat_automation_deliveries (automation_id, received_at);
CREATE INDEX IF NOT EXISTS chat_conversations_automation_id_index on chat_conversations (automation_id);

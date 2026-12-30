-- Esquema inicial: el estado final de las migraciones Knex de apps/gateway/src/db/migrations.ts.
-- Mismas tablas, columnas, índices y nombres. IF NOT EXISTS deja abrir una base creada por el gateway TS.

CREATE TABLE IF NOT EXISTS a2a_push_configs (
  id varchar(64) NOT NULL,
  task_id varchar(64) NOT NULL,
  url text NOT NULL,
  token_enc text,
  created_at varchar(40) NOT NULL,
  CONSTRAINT a2a_push_configs_pkey PRIMARY KEY (id)
);
CREATE TABLE IF NOT EXISTS a2a_tasks (
  id varchar(64) NOT NULL,
  context_id varchar(64) NOT NULL,
  skill_id varchar(191) NOT NULL,
  skill_kind varchar(16) NOT NULL,
  actor_id varchar(64),
  actor_email varchar(191),
  state varchar(32) NOT NULL,
  input_message text NOT NULL,
  status_message text,
  artifacts text,
  history text,
  error text,
  conversation_id varchar(64),
  created_at varchar(40) NOT NULL,
  updated_at varchar(40) NOT NULL,
  CONSTRAINT a2a_tasks_pkey PRIMARY KEY (id)
);
CREATE TABLE IF NOT EXISTS app_keyring (
  id varchar(32) NOT NULL,
  provider varchar(32) NOT NULL,
  wrapped_dek text NOT NULL,
  created_at varchar(40) NOT NULL,
  CONSTRAINT app_keyring_pkey PRIMARY KEY (id)
);
CREATE TABLE IF NOT EXISTS audit_log (
  seq bigserial NOT NULL,
  id varchar(64) NOT NULL,
  ts varchar(40) NOT NULL,
  category varchar(32) NOT NULL,
  action varchar(191) NOT NULL,
  actor_id varchar(64),
  actor_email varchar(255),
  actor_role varchar(32),
  resource_type varchar(64),
  resource_id varchar(191),
  outcome varchar(16) NOT NULL,
  ip varchar(64),
  details text,
  prev_hash varchar(64) NOT NULL,
  hash varchar(64) NOT NULL,
  CONSTRAINT audit_log_id_unique UNIQUE (id),
  CONSTRAINT audit_log_pkey PRIMARY KEY (seq)
);
CREATE TABLE IF NOT EXISTS chat_agents (
  id varchar(255) NOT NULL,
  name varchar(255) NOT NULL,
  description varchar(500) DEFAULT '' NOT NULL,
  instructions text NOT NULL,
  provider_id varchar(255) DEFAULT '' NOT NULL,
  model varchar(255) DEFAULT '' NOT NULL,
  tool_ids text,
  access varchar(255) DEFAULT 'restricted' NOT NULL,
  allowed_teams text,
  allowed_users text,
  enabled boolean DEFAULT true NOT NULL,
  created_at varchar(255) NOT NULL,
  updated_at varchar(255) NOT NULL,
  CONSTRAINT chat_agents_pkey PRIMARY KEY (id)
);
CREATE TABLE IF NOT EXISTS chat_assistants (
  id varchar(255) NOT NULL,
  user_id varchar(255) NOT NULL,
  name varchar(255) NOT NULL,
  instructions text NOT NULL,
  provider_id varchar(255) DEFAULT '' NOT NULL,
  model varchar(255) DEFAULT '' NOT NULL,
  vserver_slug varchar(255) DEFAULT '' NOT NULL,
  created_at varchar(255) NOT NULL,
  updated_at varchar(255) NOT NULL,
  CONSTRAINT chat_assistants_pkey PRIMARY KEY (id)
);
CREATE TABLE IF NOT EXISTS chat_attachments (
  id varchar(64) NOT NULL,
  conversation_id varchar(64) NOT NULL,
  message_id varchar(64),
  user_id varchar(64) NOT NULL,
  name varchar(255) NOT NULL,
  mime varchar(191) NOT NULL,
  size integer NOT NULL,
  kind varchar(32) NOT NULL,
  extracted_text text NOT NULL,
  data_b64 text NOT NULL,
  created_at varchar(40) NOT NULL,
  CONSTRAINT chat_attachments_pkey PRIMARY KEY (id)
);
CREATE TABLE IF NOT EXISTS chat_automation_deliveries (
  id varchar(255) NOT NULL,
  automation_id varchar(255) NOT NULL,
  user_id varchar(255) NOT NULL,
  received_at varchar(255) NOT NULL,
  outcome varchar(255) NOT NULL,
  reason text,
  payload text,
  truncated boolean DEFAULT false NOT NULL,
  CONSTRAINT chat_automation_deliveries_pkey PRIMARY KEY (id)
);
CREATE TABLE IF NOT EXISTS chat_automation_runs (
  id varchar(255) NOT NULL,
  automation_id varchar(255) NOT NULL,
  user_id varchar(255) NOT NULL,
  trigger varchar(255) NOT NULL,
  status varchar(255) NOT NULL,
  error text,
  conversation_id varchar(255),
  started_at varchar(255) NOT NULL,
  finished_at varchar(255),
  summary text,
  CONSTRAINT chat_automation_runs_pkey PRIMARY KEY (id)
);
CREATE TABLE IF NOT EXISTS chat_automations (
  id varchar(255) NOT NULL,
  user_id varchar(255) NOT NULL,
  name varchar(255) NOT NULL,
  prompt text NOT NULL,
  provider_id varchar(255) NOT NULL,
  model varchar(255) NOT NULL,
  vserver_slug varchar(255) DEFAULT '' NOT NULL,
  project_id varchar(255),
  kind varchar(255) NOT NULL,
  cron varchar(255) DEFAULT '' NOT NULL,
  run_at varchar(255) DEFAULT '' NOT NULL,
  timezone varchar(255) DEFAULT 'UTC' NOT NULL,
  enabled boolean DEFAULT true NOT NULL,
  next_run_at varchar(255),
  last_run_at varchar(255),
  last_status varchar(255),
  last_error text,
  last_conversation_id varchar(255),
  created_at varchar(255) NOT NULL,
  updated_at varchar(255) NOT NULL,
  agent_id varchar(255),
  event_token varchar(64),
  event_auth varchar(16) DEFAULT 'none' NOT NULL,
  event_secret text,
  payload_template text,
  event_filter text,
  max_runs_per_hour integer DEFAULT 60 NOT NULL,
  history_limit integer DEFAULT 10 NOT NULL,
  memory_enabled boolean DEFAULT false NOT NULL,
  tool_ids text,
  CONSTRAINT chat_schedules_pkey PRIMARY KEY (id)
);
CREATE TABLE IF NOT EXISTS chat_conversations (
  id varchar(64) NOT NULL,
  user_id varchar(64) NOT NULL,
  project_id varchar(64),
  title varchar(255) DEFAULT 'New chat' NOT NULL,
  provider_id varchar(64) DEFAULT '' NOT NULL,
  model varchar(191) DEFAULT '' NOT NULL,
  vserver_slug varchar(191) DEFAULT '' NOT NULL,
  created_at varchar(40) NOT NULL,
  updated_at varchar(40) NOT NULL,
  tags text,
  assistant_id varchar(255),
  pinned integer DEFAULT 0 NOT NULL,
  archived integer DEFAULT 0 NOT NULL,
  web_search integer DEFAULT 0 NOT NULL,
  agent_id varchar(255),
  automation_id varchar(64),
  tool_ids text,
  CONSTRAINT chat_conversations_pkey PRIMARY KEY (id)
);
CREATE TABLE IF NOT EXISTS chat_memory (
  id varchar(255) NOT NULL,
  user_id varchar(255) NOT NULL,
  content text NOT NULL,
  created_at varchar(255) NOT NULL,
  updated_at varchar(255) NOT NULL,
  CONSTRAINT chat_memory_pkey PRIMARY KEY (id)
);
CREATE TABLE IF NOT EXISTS chat_messages (
  id varchar(64) NOT NULL,
  conversation_id varchar(64) NOT NULL,
  role varchar(32) NOT NULL,
  content text NOT NULL,
  created_at varchar(40) NOT NULL,
  model_content text,
  CONSTRAINT chat_messages_pkey PRIMARY KEY (id)
);
CREATE TABLE IF NOT EXISTS chat_project_documents (
  id varchar(64) NOT NULL,
  project_id varchar(64) NOT NULL,
  user_id varchar(64) NOT NULL,
  name varchar(200) NOT NULL,
  content text NOT NULL,
  created_at varchar(40) NOT NULL,
  updated_at varchar(40) NOT NULL,
  CONSTRAINT chat_project_documents_pkey PRIMARY KEY (id)
);
CREATE TABLE IF NOT EXISTS chat_project_members (
  project_id varchar(255) NOT NULL,
  user_id varchar(255) NOT NULL,
  role varchar(255) NOT NULL,
  created_at varchar(255) NOT NULL,
  CONSTRAINT chat_project_members_pkey PRIMARY KEY (project_id, user_id)
);
CREATE TABLE IF NOT EXISTS chat_projects (
  id varchar(64) NOT NULL,
  user_id varchar(64) NOT NULL,
  name varchar(255) NOT NULL,
  created_at varchar(40) NOT NULL,
  updated_at varchar(40) NOT NULL,
  instructions text,
  tool_ids text,
  default_model varchar(255),
  CONSTRAINT chat_projects_pkey PRIMARY KEY (id)
);
CREATE TABLE IF NOT EXISTS chat_user_prompts (
  id varchar(255) NOT NULL,
  user_id varchar(255) NOT NULL,
  name varchar(255) NOT NULL,
  content text NOT NULL,
  created_at varchar(255) NOT NULL,
  updated_at varchar(255) NOT NULL,
  CONSTRAINT chat_user_prompts_pkey PRIMARY KEY (id)
);
CREATE TABLE IF NOT EXISTS llm_providers (
  id varchar(64) NOT NULL,
  name varchar(255) NOT NULL,
  type varchar(32) NOT NULL,
  base_url text NOT NULL,
  api_key text NOT NULL,
  default_model varchar(191) DEFAULT '' NOT NULL,
  models text NOT NULL,
  enabled integer DEFAULT 1 NOT NULL,
  status varchar(32) DEFAULT 'unknown' NOT NULL,
  last_error text NOT NULL,
  last_tested_at varchar(40),
  created_at varchar(40) NOT NULL,
  updated_at varchar(40) NOT NULL,
  CONSTRAINT llm_providers_pkey PRIMARY KEY (id)
);
CREATE TABLE IF NOT EXISTS local_prompts (
  id varchar(64) NOT NULL,
  name varchar(191) NOT NULL,
  slug varchar(191) NOT NULL,
  description text NOT NULL,
  template text NOT NULL,
  arguments text NOT NULL,
  role varchar(32) DEFAULT 'user' NOT NULL,
  enabled integer DEFAULT 1 NOT NULL,
  version integer DEFAULT 1 NOT NULL,
  created_at varchar(40) NOT NULL,
  updated_at varchar(40) NOT NULL,
  CONSTRAINT local_prompts_name_unique UNIQUE (name),
  CONSTRAINT local_prompts_pkey PRIMARY KEY (id)
);
CREATE TABLE IF NOT EXISTS oauth_auth_codes (
  code varchar(191) NOT NULL,
  client_id varchar(64) NOT NULL,
  user_id varchar(64) NOT NULL,
  redirect_uri text NOT NULL,
  code_challenge varchar(191) NOT NULL,
  code_challenge_method varchar(16) DEFAULT 'S256' NOT NULL,
  scope text NOT NULL,
  resource text NOT NULL,
  expires_at varchar(40) NOT NULL,
  created_at varchar(40) NOT NULL,
  CONSTRAINT oauth_auth_codes_pkey PRIMARY KEY (code)
);
CREATE TABLE IF NOT EXISTS oauth_clients (
  id varchar(64) NOT NULL,
  name varchar(255) DEFAULT '' NOT NULL,
  redirect_uris text NOT NULL,
  grant_types text NOT NULL,
  scope text NOT NULL,
  token_endpoint_auth_method varchar(32) DEFAULT 'none' NOT NULL,
  created_at varchar(40) NOT NULL,
  CONSTRAINT oauth_clients_pkey PRIMARY KEY (id)
);
CREATE TABLE IF NOT EXISTS oauth_pending (
  id varchar(64) NOT NULL,
  client_id varchar(64) NOT NULL,
  redirect_uri text NOT NULL,
  code_challenge varchar(191) NOT NULL,
  code_challenge_method varchar(16) DEFAULT 'S256' NOT NULL,
  scope text NOT NULL,
  state text NOT NULL,
  resource text NOT NULL,
  binding_hash varchar(191) DEFAULT '' NOT NULL,
  expires_at varchar(40) NOT NULL,
  created_at varchar(40) NOT NULL,
  CONSTRAINT oauth_pending_pkey PRIMARY KEY (id)
);
CREATE TABLE IF NOT EXISTS oauth_refresh_tokens (
  id varchar(64) NOT NULL,
  token_hash varchar(191) NOT NULL,
  client_id varchar(64) NOT NULL,
  user_id varchar(64) NOT NULL,
  scope text NOT NULL,
  expires_at varchar(40) NOT NULL,
  created_at varchar(40) NOT NULL,
  CONSTRAINT oauth_refresh_tokens_pkey PRIMARY KEY (id),
  CONSTRAINT oauth_refresh_tokens_token_hash_unique UNIQUE (token_hash)
);
CREATE TABLE IF NOT EXISTS pipeline_steps (
  scope varchar(64) DEFAULT 'global' NOT NULL,
  hook_point varchar(48) NOT NULL,
  plugin_id varchar(64) NOT NULL,
  "position" integer DEFAULT 0 NOT NULL,
  enabled integer DEFAULT 1 NOT NULL,
  CONSTRAINT pipeline_steps_new_pkey PRIMARY KEY (scope, hook_point, plugin_id)
);
CREATE TABLE IF NOT EXISTS plugins (
  id varchar(64) NOT NULL,
  type varchar(32) NOT NULL,
  name varchar(255) NOT NULL,
  version varchar(32) DEFAULT '0.1.0' NOT NULL,
  description text NOT NULL,
  author varchar(255) DEFAULT '' NOT NULL,
  priority integer DEFAULT 100 NOT NULL,
  source text NOT NULL,
  code text NOT NULL,
  manifest text NOT NULL,
  config text NOT NULL,
  enabled integer DEFAULT 0 NOT NULL,
  error text NOT NULL,
  installed_at varchar(40) NOT NULL,
  updated_at varchar(40) NOT NULL,
  CONSTRAINT plugins_pkey PRIMARY KEY (id)
);
CREATE TABLE IF NOT EXISTS prompts (
  id varchar(64) NOT NULL,
  server_id varchar(64) NOT NULL,
  name varchar(255) NOT NULL,
  description text NOT NULL,
  arguments text NOT NULL,
  enabled integer DEFAULT 1 NOT NULL,
  created_at varchar(40) NOT NULL,
  updated_at varchar(40) NOT NULL,
  CONSTRAINT prompts_pkey PRIMARY KEY (id)
);
CREATE TABLE IF NOT EXISTS resources (
  id varchar(64) NOT NULL,
  server_id varchar(64) NOT NULL,
  uri text NOT NULL,
  name varchar(255) DEFAULT '' NOT NULL,
  description text NOT NULL,
  mime_type varchar(191) DEFAULT '' NOT NULL,
  enabled integer DEFAULT 1 NOT NULL,
  created_at varchar(40) NOT NULL,
  updated_at varchar(40) NOT NULL,
  CONSTRAINT resources_pkey PRIMARY KEY (id)
);
CREATE TABLE IF NOT EXISTS server_oauth (
  server_id varchar(64) NOT NULL,
  auth_server_url text NOT NULL,
  metadata text NOT NULL,
  client_info_enc text NOT NULL,
  resource text NOT NULL,
  scope text NOT NULL,
  access_token_enc text NOT NULL,
  refresh_token_enc text NOT NULL,
  expires_at varchar(40) DEFAULT '' NOT NULL,
  created_at varchar(40) NOT NULL,
  updated_at varchar(40) NOT NULL,
  operator_config_enc text,
  CONSTRAINT server_oauth_pkey PRIMARY KEY (server_id)
);
CREATE TABLE IF NOT EXISTS server_oauth_pending (
  state varchar(191) NOT NULL,
  server_id varchar(64) NOT NULL,
  code_verifier text NOT NULL,
  redirect_uri text NOT NULL,
  expires_at varchar(40) NOT NULL,
  created_at varchar(40) NOT NULL,
  CONSTRAINT server_oauth_pending_pkey PRIMARY KEY (state)
);
CREATE TABLE IF NOT EXISTS servers (
  id varchar(64) NOT NULL,
  name varchar(255) NOT NULL,
  slug varchar(191) NOT NULL,
  description text NOT NULL,
  transport varchar(32) NOT NULL,
  url text NOT NULL,
  command text NOT NULL,
  args text NOT NULL,
  env text NOT NULL,
  headers text NOT NULL,
  auth_type varchar(32) DEFAULT 'none' NOT NULL,
  auth_value text NOT NULL,
  enabled integer DEFAULT 1 NOT NULL,
  status varchar(32) DEFAULT 'unknown' NOT NULL,
  last_error text NOT NULL,
  last_seen_at varchar(40),
  created_at varchar(40) NOT NULL,
  updated_at varchar(40) NOT NULL,
  tls_ca text,
  tls_client_cert text,
  tls_client_key text,
  plugin_config text,
  CONSTRAINT servers_pkey PRIMARY KEY (id),
  CONSTRAINT servers_slug_unique UNIQUE (slug)
);
CREATE TABLE IF NOT EXISTS sessions (
  jti varchar(64) NOT NULL,
  user_id varchar(64) NOT NULL,
  created_at varchar(40) NOT NULL,
  last_seen_at varchar(40) NOT NULL,
  expires_at varchar(40) NOT NULL,
  revoked integer DEFAULT 0 NOT NULL,
  ip varchar(64),
  user_agent text,
  CONSTRAINT sessions_jti_unique UNIQUE (jti)
);
CREATE TABLE IF NOT EXISTS settings (
  id varchar(64) NOT NULL,
  data text NOT NULL,
  updated_at varchar(40) NOT NULL,
  CONSTRAINT settings_pkey PRIMARY KEY (id)
);
CREATE TABLE IF NOT EXISTS team_members (
  team_id varchar(64) NOT NULL,
  user_id varchar(64) NOT NULL,
  role varchar(32) DEFAULT 'member' NOT NULL,
  joined_at varchar(40) NOT NULL,
  CONSTRAINT team_members_pkey PRIMARY KEY (team_id, user_id)
);
CREATE TABLE IF NOT EXISTS team_server_tools (
  team_id varchar(64) NOT NULL,
  virtual_server_id varchar(64) NOT NULL,
  tool_id varchar(64) NOT NULL,
  CONSTRAINT team_server_tools_pkey PRIMARY KEY (team_id, virtual_server_id, tool_id)
);
CREATE TABLE IF NOT EXISTS teams (
  id varchar(64) NOT NULL,
  name varchar(255) NOT NULL,
  slug varchar(191) NOT NULL,
  description text NOT NULL,
  created_at varchar(40) NOT NULL,
  updated_at varchar(40) NOT NULL,
  CONSTRAINT teams_pkey PRIMARY KEY (id),
  CONSTRAINT teams_slug_unique UNIQUE (slug)
);
CREATE TABLE IF NOT EXISTS token_revocations (
  jti varchar(191) NOT NULL,
  revoked_at varchar(40) NOT NULL,
  CONSTRAINT token_revocations_pkey PRIMARY KEY (jti)
);
CREATE TABLE IF NOT EXISTS tool_approvals (
  id varchar(64) NOT NULL,
  server_id varchar(64) NOT NULL,
  server_name varchar(191) DEFAULT '' NOT NULL,
  tool_name varchar(191) NOT NULL,
  mcp_endpoint_id varchar(64),
  actor_id varchar(64),
  actor_email varchar(191),
  args_preview text,
  status varchar(16) DEFAULT 'pending' NOT NULL,
  reason text,
  resolved_by varchar(191),
  created_at varchar(40) NOT NULL,
  resolved_at varchar(40),
  CONSTRAINT tool_approvals_id_unique UNIQUE (id)
);
CREATE TABLE IF NOT EXISTS tool_fingerprints (
  id varchar(64) NOT NULL,
  server_id varchar(64) NOT NULL,
  tool_name varchar(191) NOT NULL,
  approved_hash varchar(64) NOT NULL,
  approved_desc text,
  approved_at varchar(40) NOT NULL,
  approved_by varchar(191) NOT NULL,
  pending_hash varchar(64),
  pending_desc text,
  status varchar(16) DEFAULT 'approved' NOT NULL,
  first_seen_at varchar(40) NOT NULL,
  updated_at varchar(40) NOT NULL,
  CONSTRAINT tool_fingerprints_id_unique UNIQUE (id)
);
CREATE TABLE IF NOT EXISTS tools (
  id varchar(64) NOT NULL,
  server_id varchar(64) NOT NULL,
  name varchar(255) NOT NULL,
  description text NOT NULL,
  input_schema text NOT NULL,
  enabled integer DEFAULT 1 NOT NULL,
  created_at varchar(40) NOT NULL,
  updated_at varchar(40) NOT NULL,
  CONSTRAINT tools_pkey PRIMARY KEY (id)
);
CREATE TABLE IF NOT EXISTS usage_counters (
  period_key varchar(16) NOT NULL,
  scope_type varchar(16) NOT NULL,
  scope_id varchar(64) DEFAULT '' NOT NULL,
  calls integer DEFAULT 0 NOT NULL,
  input_tokens bigint DEFAULT '0'::bigint NOT NULL,
  output_tokens bigint DEFAULT '0'::bigint NOT NULL,
  updated_at varchar(40) NOT NULL,
  CONSTRAINT usage_counters_pkey PRIMARY KEY (period_key, scope_type, scope_id)
);
CREATE TABLE IF NOT EXISTS users (
  id varchar(64) NOT NULL,
  email varchar(191) NOT NULL,
  name varchar(255) DEFAULT '' NOT NULL,
  role varchar(32) DEFAULT 'viewer' NOT NULL,
  password_hash text NOT NULL,
  created_at varchar(40) NOT NULL,
  updated_at varchar(40) NOT NULL,
  disabled integer DEFAULT 0 NOT NULL,
  CONSTRAINT users_email_unique UNIQUE (email),
  CONSTRAINT users_pkey PRIMARY KEY (id)
);
CREATE TABLE IF NOT EXISTS virtual_servers (
  id varchar(64) NOT NULL,
  name varchar(255) NOT NULL,
  slug varchar(191) NOT NULL,
  description text NOT NULL,
  tool_ids text NOT NULL,
  resource_ids text NOT NULL,
  prompt_ids text NOT NULL,
  access varchar(32) DEFAULT 'authenticated' NOT NULL,
  allowed_roles text NOT NULL,
  allowed_teams text NOT NULL,
  enabled integer DEFAULT 1 NOT NULL,
  created_at varchar(40) NOT NULL,
  updated_at varchar(40) NOT NULL,
  CONSTRAINT virtual_servers_pkey PRIMARY KEY (id),
  CONSTRAINT virtual_servers_slug_unique UNIQUE (slug)
);
CREATE INDEX IF NOT EXISTS a2a_push_configs_task_id_index ON a2a_push_configs (task_id);
CREATE INDEX IF NOT EXISTS a2a_tasks_context_id_index ON a2a_tasks (context_id);
CREATE INDEX IF NOT EXISTS a2a_tasks_created_at_index ON a2a_tasks (created_at);
CREATE INDEX IF NOT EXISTS a2a_tasks_state_index ON a2a_tasks (state);
CREATE INDEX IF NOT EXISTS audit_log_actor_id_index ON audit_log (actor_id);
CREATE INDEX IF NOT EXISTS audit_log_category_index ON audit_log (category);
CREATE INDEX IF NOT EXISTS audit_log_category_seq_idx ON audit_log (category, seq);
CREATE INDEX IF NOT EXISTS audit_log_resource_id_idx ON audit_log (resource_id);
CREATE INDEX IF NOT EXISTS audit_log_resource_type_seq_idx ON audit_log (resource_type, seq);
CREATE INDEX IF NOT EXISTS audit_log_ts_index ON audit_log (ts);
CREATE INDEX IF NOT EXISTS chat_assistants_user_id_index ON chat_assistants (user_id);
CREATE INDEX IF NOT EXISTS chat_attachments_conversation_id_index ON chat_attachments (conversation_id);
CREATE INDEX IF NOT EXISTS chat_attachments_message_id_index ON chat_attachments (message_id);
CREATE INDEX IF NOT EXISTS chat_automation_deliveries_automation_id_received_at_index ON chat_automation_deliveries (automation_id, received_at);
CREATE INDEX IF NOT EXISTS chat_automation_runs_automation_id_started_at_index ON chat_automation_runs (automation_id, started_at);
CREATE INDEX IF NOT EXISTS chat_automations_event_token_index ON chat_automations (event_token);
CREATE INDEX IF NOT EXISTS chat_conversations_automation_id_index ON chat_conversations (automation_id);
CREATE INDEX IF NOT EXISTS chat_conversations_user_id_index ON chat_conversations (user_id);
CREATE INDEX IF NOT EXISTS chat_memory_user_id_index ON chat_memory (user_id);
CREATE INDEX IF NOT EXISTS chat_messages_conversation_id_index ON chat_messages (conversation_id);
CREATE INDEX IF NOT EXISTS chat_project_documents_project_id_index ON chat_project_documents (project_id);
CREATE INDEX IF NOT EXISTS chat_project_members_user_id_index ON chat_project_members (user_id);
CREATE INDEX IF NOT EXISTS chat_projects_user_id_index ON chat_projects (user_id);
CREATE INDEX IF NOT EXISTS chat_schedules_next_run_at_index ON chat_automations (next_run_at);
CREATE INDEX IF NOT EXISTS chat_schedules_user_id_index ON chat_automations (user_id);
CREATE INDEX IF NOT EXISTS chat_user_prompts_user_id_index ON chat_user_prompts (user_id);
CREATE INDEX IF NOT EXISTS oauth_refresh_tokens_user_id_index ON oauth_refresh_tokens (user_id);
CREATE INDEX IF NOT EXISTS pipeline_steps_new_scope_hook_point_index ON pipeline_steps (scope, hook_point);
CREATE INDEX IF NOT EXISTS prompts_server_id_index ON prompts (server_id);
CREATE INDEX IF NOT EXISTS resources_server_id_index ON resources (server_id);
CREATE INDEX IF NOT EXISTS sessions_user_id_index ON sessions (user_id);
CREATE INDEX IF NOT EXISTS team_members_user_id_index ON team_members (user_id);
CREATE INDEX IF NOT EXISTS team_server_tools_team_id_virtual_server_id_index ON team_server_tools (team_id, virtual_server_id);
CREATE INDEX IF NOT EXISTS tool_approvals_created_at_index ON tool_approvals (created_at);
CREATE INDEX IF NOT EXISTS tool_approvals_status_index ON tool_approvals (status);
CREATE INDEX IF NOT EXISTS tool_fingerprints_server_id_index ON tool_fingerprints (server_id);
CREATE INDEX IF NOT EXISTS tool_fingerprints_status_index ON tool_fingerprints (status);
CREATE INDEX IF NOT EXISTS tools_server_id_index ON tools (server_id);

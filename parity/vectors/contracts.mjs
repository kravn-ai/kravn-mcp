// Genera las respuestas de referencia de los contratos zod, para probar que el validador de Rust
// acepta, completa y rechaza lo mismo, con los mismos mensajes.
//
// Uso, desde la raíz del repo y con los contratos compilados:
//   node parity/vectors/contracts.mjs > crates/kravn-gateway/tests/fixtures/contracts.json
import * as c from '../../packages/contracts/dist/index.js';

const long = (n) => 'x'.repeat(n);
const emails = ['a@b.co', 'A.b+c@Sub.Example.COM', '.a@b.co', 'a..b@c.co', 'a@b', 'a@-b.co', 'ñ@b.co', "o'k@b.co", ''];
const bad = [undefined, null, 'texto', 3, true, []];

const cases = {
  setup: [
    ...bad, {},
    { email: 'a@b.co', password: '12345678' },
    { email: 'a@b.co', password: '1234567', name: 5, instanceName: '' },
    { email: 'a@b.co', password: long(201), name: long(121), instanceName: long(81) },
    { email: `${long(250)}@b.co`, password: '12345678', extra: 1 },
    { email: 'a@b.co', password: '😀😀😀😀', name: null },
    ...emails.map((email) => ({ email, password: '12345678' })),
  ],
  login: [{}, { email: 'x', password: '' }, { email: 'a@b.co', password: 'x' }, { email: 1, password: [] }],
  register: [{ email: 'a@b.co', password: '12345678', name: 'Ana' }, { email: 'a@b.co', password: 'corta' }],
  settings: [
    ...bad, {},
    { general: { instanceName: '', publicUrl: 'no-es-url', locale: 'es' } },
    { general: { publicUrl: 'https://x.example/a', locale: 'es-AR', otro: 1 } },
    { general: { publicUrl: 5, locale: 5 } },
    { general: null, security: 'x' },
    { security: { rateLimitPerMinute: 0, ssrfBlockedHosts: ['a', 1, null] } },
    { security: { rateLimitPerMinute: 1.5, allowedModels: 'x' } },
    { security: { rateLimitPerMinute: 100001, csrfEnabled: 'si' } },
    { governance: { toolPinning: 'nunca', dailyTokenBudget: -1, chatMaxToolRounds: 41 } },
    { governance: { chatMaxToolRounds: 0 } },
    { mcp: { requestTimeoutMs: '10' } },
    { federation: { allowAllDomains: true, allowedDomains: ['a.com'] } },
    { federation: { allowAllDomains: true, allowedDomains: ['a.com'], healthCheckIntervalMs: 0 } },
    { federation: { allowAllDomains: true, allowedDomains: 'a.com' } },
    { auth: { loginRateLimit: { maxAttempts: 0 }, sessionTtlMinutes: 43201 } },
    { branding: { logoDataUri: 'http://x', primaryColor: 'rojo', tagline: long(161) } },
    { branding: { logoDataUri: 'data:image/png;base64,AA', primaryColor: '#325ea8' } },
    { branding: { logoDataUri: long(512001) } },
  ],
  merge: [
    null, {}, 'x', [], { general: null }, { general: 'x' }, { general: { instanceName: 'Otra', nuevo: 1 } },
    { security: { ssrfBlockedHosts: [] } }, { general: { locale: null } }, { auth: { loginRateLimit: { maxAttempts: 3 } } },
    { federation: { allowAllDomains: true, allowedDomains: ['a.com'] } }, { general: { instanceName: 3 } },
    { branding: { primaryColor: 'rojo' } },
  ],
  createUser: [
    ...bad, {}, { email: 'A@b.co', password: '12345678' }, { email: `${long(300)}@b.co`, password: '12345678' },
    { email: 'a', password: 'x', name: long(121), role: 'root' }, { email: 'a@b.co', password: long(201), role: null },
  ],
  updateUser: [
    ...bad, {}, { otro: 1 }, { name: '' }, { disabled: 'si', role: 'root' }, { password: 'x' }, { email: null },
    { name: long(121), email: 'x', role: 'admin', password: '12345678', disabled: false },
  ],
  createTeam: [...bad, {}, { name: '' }, { name: 'Datos', extra: 1 }, { name: long(121), description: long(2001) }],
  updateTeam: [...bad, {}, { name: '' }, { description: '' }, { name: null, description: 3 }],
  addMember: [...bad, {}, { userId: '' }, { userId: 'u' }, { userId: 'u', role: 'owner' }, { userId: 'u', role: 'jefe' }],
  teamAccess: [...bad, {}, { granted: true }, { granted: true, toolIds: null }, { granted: 1, toolIds: ['a', 2] }, { granted: false, toolIds: [] }],
  updateAuthConfig: [
    ...bad, {}, { saml: null, oauthProviders: {} }, { saml: {}, autoProvision: 'si', defaultRole: 'root' },
    { oauthProviders: [{ id: 'entra', label: 'Entra', discoveryUrl: 'https://idp.example/x', clientId: 'c', otro: 1 }] },
    { oauthProviders: [{ id: 'Con Espacio', label: '', discoveryUrl: 'nada', clientId: '' }, {}, 'x'] },
    { oauthProviders: [{ id: long(41), label: long(61), discoveryUrl: 'https://x.example', clientId: 'c', clientSecret: 5, scopes: ['a', 1], enabled: 0 }] },
    { oauthProviders: [{ id: '', label: 'x', discoveryUrl: 'https://x.example', clientId: 'c', clientSecret: '', scopes: [], enabled: false }] },
    { saml: { enabled: true, label: long(61), entryPoint: 5, issuer: '', idpIssuer: null, idpCert: 3, emailAttribute: '' } },
    { saml: { enabled: true, label: '', entryPoint: 'no-es-url', idpCert: 'x', nuevo: 1 } },
    { autoProvision: false, defaultRole: 'admin', adminEmails: ['Jefa@b.co', 'x', 3, `${long(250)}@b.co`] },
    { adminEmails: Array(51).fill('a@b.co') }, { adminEmails: 'a@b.co' },
  ],
  createProvider: [
    ...bad, {}, { name: 'A', type: 'openai' }, { name: '', type: 'otro', baseUrl: 1, apiKey: null, models: 'a', enabled: 'si' },
    { name: long(121), type: 'openai-compatible', baseUrl: 'no-es-url', apiKey: 'k', defaultModel: 'm', models: ['a', 1], enabled: false },
    { name: 'A', type: 'azure-openai', models: [], extra: 1 },
  ],
  updateProvider: [...bad, {}, { type: 'openai' }, { name: '', models: [1], enabled: 0 }, { apiKey: '', baseUrl: '', defaultModel: '', models: [], enabled: false }],
  testProvider: [...bad, {}, { model: 'x' }, { model: null }],
  discoverModels: [...bad, {}, { providerId: null, type: 'x' }, { type: 'ollama', baseUrl: '', apiKey: '', otro: 1 }],
  createProject: [...bad, {}, { name: '' }, { name: 'P', otro: 1 }, { name: long(121), instructions: long(20001), defaultModel: long(201), toolIds: Array(201).fill('t') }, { name: 'P', instructions: '', defaultModel: 'm', toolIds: ['a', 1] }],
  updateProject: [...bad, {}, { name: '' }, { toolIds: [] }, { name: null, instructions: 3 }],
  addDocument: [...bad, {}, { name: '', content: '' }, { name: long(201), content: long(500001) }, { name: 'd', content: ' ' }],
  shareProject: [...bad, {}, { email: 'x' }, { email: 'a@b.co' }, { email: 'a@b.co', role: 'owner' }, { email: 'a@b.co', role: 'editor' }],
  createConversation: [...bad, {}, { providerId: 'p', model: 'm' }, { providerId: '', model: '', title: long(201) }, { providerId: 'p', model: 'm', projectId: null, agentId: 3 }, { title: '', providerId: 'p', model: 'm', projectId: '', agentId: 'a', vserverSlug: 'v', toolIds: ['x'] }],
  updateConversation: [...bad, {}, { otro: 1 }, { title: '' }, { title: long(201) }, { projectId: null }, { projectId: '' }, { tags: [' a ', '', '  ', long(41)] }, { tags: Array(21).fill('a') }, { pinned: 1, archived: 'x', webSearch: null }, { pinned: true, archived: false, webSearch: true }],
  createAutomation: [
    ...bad, {}, { name: 'A', prompt: 'p', providerId: 'x', model: 'm', kind: 'cron' }, { name: '', prompt: '', providerId: '', model: '', kind: 'nunca' },
    { name: 'A', prompt: 'p', providerId: 'x', model: 'm', kind: 'event', cron: long(121), runAt: long(41), timezone: long(65), eventAuth: 'x', eventSecret: long(401), payloadTemplate: long(20001), eventFilter: long(4001), maxRunsPerHour: 10001, historyLimit: 0, memoryEnabled: 1, toolIds: 'a', rotateToken: 'si' },
    { name: 'A', prompt: 'p', providerId: 'x', model: 'm', kind: 'once', runAt: '', maxRunsPerHour: 1.5, historyLimit: 101, enabled: null },
    { name: 'A', prompt: 'p', providerId: 'x', model: 'm', kind: 'event', maxRunsPerHour: 0, historyLimit: 100, toolIds: [], projectId: '', agentId: '', eventAuth: 'hmac', eventSecret: '' },
  ],
  updateAutomation: [...bad, {}, { name: '' }, { kind: 'cron', rotateToken: true, enabled: false }, { maxRunsPerHour: -1 }, { projectId: null }],
  createPrompt: [...bad, {}, { name: '', content: '' }, { name: ' ', content: 'x', otro: 1 }, { name: long(121), content: long(20001) }],
  updatePrompt: [...bad, {}, { name: '' }, { content: 'x' }],
  memory: [...bad, {}, { content: '' }, { content: ' x ' }, { content: long(2001) }],
  createAgent: [
    ...bad, {}, { name: 'A' }, { name: '', description: long(501), instructions: long(20001), access: 'public', enabled: 'si' },
    { name: 'A', toolIds: Array(201).fill('t'), allowedTeams: Array(201).fill('t'), allowedUsers: Array(1001).fill('u'), providerId: null },
    { name: 'A', access: 'authenticated', enabled: false, toolIds: ['a'], allowedTeams: [], allowedUsers: ['u'], model: '', extra: 1 },
  ],
  updateAgent: [...bad, {}, { name: '' }, { access: 'restricted', allowedTeams: ['t'] }],
  importSamlMetadata: [...bad, {}, { url: 1, xml: null }, { url: 'x', otro: 1 }, { xml: '<a/>' }],
};
const schemas = {
  setup: c.setupRequestSchema, login: c.loginRequestSchema, register: c.registerRequestSchema, settings: c.appSettingsSchema,
  createUser: c.createUserSchema, updateUser: c.updateUserSchema, createTeam: c.createTeamSchema,
  updateTeam: c.updateTeamSchema, addMember: c.addTeamMemberSchema, teamAccess: c.setTeamServerAccessSchema,
  updateAuthConfig: c.updateAuthConfigSchema, importSamlMetadata: c.importSamlMetadataSchema,
  createProvider: c.createLlmProviderSchema, updateProvider: c.updateLlmProviderSchema, testProvider: c.testLlmProviderSchema,
  discoverModels: c.discoverLlmModelsSchema,
  createProject: c.createChatProjectSchema, updateProject: c.updateChatProjectSchema, addDocument: c.addProjectDocumentSchema,
  shareProject: c.shareProjectSchema, createConversation: c.createConversationSchema, updateConversation: c.updateConversationSchema,
  createAutomation: c.createAutomationSchema, updateAutomation: c.updateAutomationSchema,
  createPrompt: c.createUserPromptSchema, updatePrompt: c.updateUserPromptSchema, memory: c.createMemorySchema,
  createAgent: c.createAgentSchema, updateAgent: c.updateAgentSchema,
  merge: { safeParse: (patch) => {
    try { return { success: true, data: c.mergeSettings(c.defaultSettings(), patch) }; }
    catch (error) { return { success: false, error }; }
  } },
};

// Un texto muy largo se guarda como {"$repeat": n} para no inflar el archivo.
const pack = (v) => {
  if (typeof v === 'string') return /^x{100,}/.test(v) ? { $repeat: v.match(/^x+/)[0].length, $tail: v.replace(/^x+/, '') } : v;
  if (Array.isArray(v)) return v.map(pack);
  if (v && typeof v === 'object') return Object.fromEntries(Object.entries(v).map(([k, x]) => [k, pack(x)]));
  return v;
};
for (const s of Object.keys(cases)) if (!schemas[s]) throw new Error(`no hay contrato para ${s}`);
const out = [];
for (const [schema, inputs] of Object.entries(cases)) {
  for (const input of inputs) {
    const r = schemas[schema].safeParse(input);
    out.push({
      schema, ...(input === undefined ? { undefined: true } : { input: pack(input) }),
      ...(r.success ? { output: JSON.stringify(pack(r.data)) } : { message: r.error.message }),
    });
  }
}
process.stdout.write(`[\n${out.map((x) => JSON.stringify(x)).join(',\n')}\n]\n`);

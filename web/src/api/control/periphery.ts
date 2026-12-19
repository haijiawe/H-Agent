// Product-level periphery routes (connectors, webhooks, IM bridge, shares,
// voice, forge bindings, desktop policy and public share viewer).
//
// Transport still lives in `core/client.ts`: this module only chooses paths,
// shapes requests, and parses answers defensively so an older server degrades
// to empty lists rather than handing a panel `undefined`.
import { AgentClient, captureToken } from '../core/client';

let fallback: AgentClient | null = null;

function http(client?: AgentClient): AgentClient {
  if (client !== null && client !== undefined) return client;
  fallback ??= new AgentClient({ token: captureToken() });
  return fallback;
}

function asRecord(value: unknown): Record<string, unknown> | null {
  return typeof value === 'object' && value !== null ? (value as Record<string, unknown>) : null;
}

function text(value: unknown): string {
  return typeof value === 'string' ? value : '';
}

function optionalText(value: unknown): string | undefined {
  const out = text(value);
  return out === '' ? undefined : out;
}

function count(value: unknown): number {
  return typeof value === 'number' && Number.isFinite(value) ? value : 0;
}

function flag(value: unknown, fallbackValue = false): boolean {
  return typeof value === 'boolean' ? value : fallbackValue;
}

function rows(value: unknown, key: string): Record<string, unknown>[] {
  const body = asRecord(value);
  const raw = body?.[key];
  if (!Array.isArray(raw)) return [];
  return raw.map(asRecord).filter((row): row is Record<string, unknown> => row !== null);
}

// ---- connectors -----------------------------------------------------------

export interface ConnectorTemplate {
  name: string;
  version: string;
  description: string;
  command: string;
  defaultArgs: string[];
  skill: string;
  prompt: string;
}

export interface ConnectorRow extends ConnectorTemplate {
  available: boolean;
  path?: string;
  pinnedVersion?: string;
  skillCommit?: string;
  skillDigest?: string;
  trustedHosts: string[];
  skillPin: string;
}

export interface ConnectorReport {
  connectors: ConnectorRow[];
  templates: ConnectorTemplate[];
}

export interface ConnectorAccount {
  id: string;
  connector: string;
  label: string;
  authUrl?: string;
  status: string;
  lastError?: string;
  createdAt: number;
  updatedAt: number;
  lastRunAt?: number;
  lastExitCode?: number;
  busy: boolean;
  installed: boolean;
  trustedHosts: string[];
}

export interface ConnectorVerifyCheck {
  name: string;
  command: string;
  pinnedVersion?: string;
  actualVersion?: string;
  versionOk: boolean;
  versionError?: string;
  skillPin: string;
  ok: boolean;
}

export interface ConnectorVerifyReport {
  checks: ConnectorVerifyCheck[];
  ok: boolean;
}

function parseConnector(value: Record<string, unknown>): ConnectorTemplate {
  return {
    name: text(value.name),
    version: text(value.version),
    description: text(value.description),
    command: text(value.command),
    defaultArgs: Array.isArray(value.defaultArgs)
      ? value.defaultArgs.filter((arg): arg is string => typeof arg === 'string')
      : [],
    skill: text(value.skill),
    prompt: text(value.prompt),
  };
}

function parseSkillPin(value: unknown): string {
  const state = text(asRecord(value)?.state);
  return state === '' ? 'unpinned' : state;
}

export function parseConnectorReport(value: unknown): ConnectorReport {
  return {
    connectors: rows(value, 'connectors').map((row) => ({
      ...parseConnector(row),
      available: flag(row.available),
      ...(typeof row.path === 'string' ? { path: row.path } : {}),
      ...(optionalText(row.pinnedVersion) ? { pinnedVersion: optionalText(row.pinnedVersion) } : {}),
      ...(optionalText(row.skillCommit) ? { skillCommit: optionalText(row.skillCommit) } : {}),
      ...(optionalText(row.skillDigest) ? { skillDigest: optionalText(row.skillDigest) } : {}),
      trustedHosts: Array.isArray(row.trustedHosts)
        ? row.trustedHosts.filter((host): host is string => typeof host === 'string')
        : [],
      skillPin: parseSkillPin(row.skillPin),
    })),
    templates: rows(value, 'templates').map(parseConnector),
  };
}

export function parseConnectorAccounts(value: unknown): ConnectorAccount[] {
  return rows(value, 'accounts').map((row) => ({
    id: text(row.id),
    connector: text(row.connector),
    label: text(row.label),
    ...(optionalText(row.authUrl) ? { authUrl: optionalText(row.authUrl) } : {}),
    status: text(row.status) === 'linked' ? 'linked' : 'configured',
    ...(optionalText(row.lastError) ? { lastError: optionalText(row.lastError) } : {}),
    createdAt: count(row.createdAt),
    updatedAt: count(row.updatedAt),
    ...(typeof row.lastRunAt === 'number' ? { lastRunAt: count(row.lastRunAt) } : {}),
    ...(typeof row.lastExitCode === 'number' ? { lastExitCode: count(row.lastExitCode) } : {}),
    busy: flag(row.busy),
    installed: flag(row.installed),
    trustedHosts: Array.isArray(row.trustedHosts)
      ? row.trustedHosts.filter((host): host is string => typeof host === 'string')
      : [],
  }));
}

export function parseConnectorVerifyReport(value: unknown): ConnectorVerifyReport {
  const body = asRecord(value);
  return {
    ok: flag(body?.ok),
    checks: rows(value, 'checks').map((row) => ({
      name: text(row.name),
      command: text(row.command),
      ...(optionalText(row.pinnedVersion) ? { pinnedVersion: optionalText(row.pinnedVersion) } : {}),
      ...(optionalText(row.actualVersion) ? { actualVersion: optionalText(row.actualVersion) } : {}),
      versionOk: flag(row.versionOk),
      ...(optionalText(row.versionError) ? { versionError: optionalText(row.versionError) } : {}),
      skillPin: parseSkillPin(row.skillPin),
      ok: flag(row.ok),
    })),
  };
}

export async function getConnectors(client?: AgentClient): Promise<ConnectorReport> {
  return parseConnectorReport(await http(client).getJson<unknown>('/api/periphery/connectors'));
}

export async function installConnector(
  name: string,
  input: { command?: string; description?: string; force?: boolean } = {},
  client?: AgentClient,
): Promise<void> {
  await http(client).postJson('/api/periphery/connectors', {
    name,
    ...(input.command ? { command: input.command } : {}),
    ...(input.description ? { description: input.description } : {}),
    ...(input.force ? { force: true } : {}),
  });
}

export async function removeConnector(name: string, client?: AgentClient): Promise<void> {
  await http(client).deleteJson(`/api/periphery/connectors/${encodeURIComponent(name)}`);
}

export async function getConnectorAccounts(client?: AgentClient): Promise<ConnectorAccount[]> {
  return parseConnectorAccounts(
    await http(client).getJson<unknown>('/api/periphery/connectors/accounts'),
  );
}

export async function connectConnectorAccount(
  input: { id: string; connector: string; label?: string; authUrl?: string },
  client?: AgentClient,
): Promise<void> {
  await http(client).postJson('/api/periphery/connectors/accounts', input);
}

export async function disconnectConnectorAccount(id: string, client?: AgentClient): Promise<void> {
  await http(client).deleteJson(`/api/periphery/connectors/accounts/${encodeURIComponent(id)}`);
}

export async function verifyConnector(
  name: string,
  client?: AgentClient,
): Promise<ConnectorVerifyReport> {
  return parseConnectorVerifyReport(
    await http(client).postJson<unknown>(
      `/api/periphery/connectors/${encodeURIComponent(name)}/verify`,
      {},
    ),
  );
}

// ---- webhooks -------------------------------------------------------------

export interface WebhookSourceRow {
  name: string;
  header: string;
  enabled: boolean;
  deliveryHeader?: string;
  workspace?: string;
  model?: string;
  profile?: string;
  workbench?: string;
  prompt?: string;
  hasSecret: boolean;
}

export interface WebhookDelivery {
  ts: number;
  source: string;
  status: number;
  accepted: boolean;
  sessionId?: string;
  seq?: number;
  deduplicated?: boolean;
  error?: string;
}

export interface WebhookReport {
  sources: WebhookSourceRow[];
  deliveries: WebhookDelivery[];
  configPath: string;
}

export interface WebhookInput {
  secret?: string;
  header?: string;
  enabled?: boolean;
  deliveryHeader?: string | null;
  workspace?: string | null;
  model?: string | null;
  profile?: string | null;
  workbench?: string | null;
  prompt?: string | null;
}

export function parseWebhookReport(value: unknown): WebhookReport {
  const body = asRecord(value);
  return {
    sources: rows(value, 'sources').map((row) => ({
      name: text(row.name),
      header: text(row.header),
      enabled: flag(row.enabled, true),
      ...(optionalText(row.deliveryHeader) ? { deliveryHeader: optionalText(row.deliveryHeader) } : {}),
      ...(optionalText(row.workspace) ? { workspace: optionalText(row.workspace) } : {}),
      ...(optionalText(row.model) ? { model: optionalText(row.model) } : {}),
      ...(optionalText(row.profile) ? { profile: optionalText(row.profile) } : {}),
      ...(optionalText(row.workbench) ? { workbench: optionalText(row.workbench) } : {}),
      ...(optionalText(row.prompt) ? { prompt: optionalText(row.prompt) } : {}),
      hasSecret: flag(row.hasSecret),
    })),
    deliveries: rows(value, 'deliveries').map((row) => ({
      ts: count(row.ts),
      source: text(row.source),
      status: count(row.status),
      accepted: flag(row.accepted),
      ...(optionalText(row.sessionId) ? { sessionId: optionalText(row.sessionId) } : {}),
      ...(typeof row.seq === 'number' ? { seq: row.seq } : {}),
      ...(typeof row.deduplicated === 'boolean' ? { deduplicated: row.deduplicated } : {}),
      ...(optionalText(row.error) ? { error: optionalText(row.error) } : {}),
    })),
    configPath: text(body?.configPath),
  };
}

export async function getWebhooks(client?: AgentClient): Promise<WebhookReport> {
  return parseWebhookReport(await http(client).getJson<unknown>('/api/periphery/webhooks'));
}

export async function upsertWebhook(
  name: string,
  input: WebhookInput,
  client?: AgentClient,
): Promise<void> {
  await http(client).putJson(`/api/periphery/webhooks/sources/${encodeURIComponent(name)}`, input);
}

export async function removeWebhook(name: string, client?: AgentClient): Promise<void> {
  await http(client).deleteJson(`/api/periphery/webhooks/sources/${encodeURIComponent(name)}`);
}

// ---- IM bridge ------------------------------------------------------------

export interface ImConnectorRow {
  name: string;
  enabled: boolean;
  authMode: 'secret' | 'hmac' | 'none';
  secretHeader: string;
  signatureHeader: string;
  signaturePrefix: string;
  timestampHeader?: string;
  maxSkewSecs: number;
  workspace?: string;
  model?: string;
  profile?: string;
  workbench?: string;
  hasSecret: boolean;
  hasReplyUrl: boolean;
  hasReplyToken: boolean;
  replyTemplate?: string;
  autoReply: boolean;
  chatIdField: string;
  textField: string;
  messageIdField: string;
  sessionIdField: string;
  chats: number;
}

export interface ImChatRow {
  connector: string;
  chatId: string;
  sessionId: string;
  lastDeliveredSeq: number;
}

export interface ImReport {
  connectors: ImConnectorRow[];
  chats: ImChatRow[];
  configPath: string;
}

export interface ImConnectorInput {
  secret?: string;
  enabled?: boolean;
  authMode?: 'secret' | 'hmac' | 'none';
  secretHeader?: string;
  signatureHeader?: string;
  signaturePrefix?: string;
  timestampHeader?: string | null;
  maxSkewSecs?: number;
  workspace?: string | null;
  model?: string | null;
  profile?: string | null;
  workbench?: string | null;
  replyUrl?: string | null;
  replyToken?: string | null;
  replyTemplate?: string | null;
  autoReply?: boolean;
  chatIdField?: string;
  textField?: string;
  messageIdField?: string;
  sessionIdField?: string;
}

export function parseImReport(value: unknown): ImReport {
  const body = asRecord(value);
  return {
    connectors: rows(value, 'connectors').map((row) => {
      const mode = text(row.authMode);
      return {
        name: text(row.name),
        enabled: flag(row.enabled, true),
        authMode: mode === 'hmac' || mode === 'none' ? mode : 'secret',
        secretHeader: text(row.secretHeader),
        signatureHeader: text(row.signatureHeader),
        signaturePrefix: text(row.signaturePrefix),
        ...(optionalText(row.timestampHeader) ? { timestampHeader: optionalText(row.timestampHeader) } : {}),
        maxSkewSecs: count(row.maxSkewSecs),
        ...(optionalText(row.workspace) ? { workspace: optionalText(row.workspace) } : {}),
        ...(optionalText(row.model) ? { model: optionalText(row.model) } : {}),
        ...(optionalText(row.profile) ? { profile: optionalText(row.profile) } : {}),
        ...(optionalText(row.workbench) ? { workbench: optionalText(row.workbench) } : {}),
        hasSecret: flag(row.hasSecret),
        hasReplyUrl: flag(row.hasReplyUrl),
        hasReplyToken: flag(row.hasReplyToken),
        ...(optionalText(row.replyTemplate) ? { replyTemplate: optionalText(row.replyTemplate) } : {}),
        autoReply: flag(row.autoReply),
        chatIdField: text(row.chatIdField),
        textField: text(row.textField),
        messageIdField: text(row.messageIdField),
        sessionIdField: text(row.sessionIdField),
        chats: count(row.chats),
      };
    }),
    chats: rows(value, 'chats').map((row) => ({
      connector: text(row.connector),
      chatId: text(row.chatId),
      sessionId: text(row.sessionId),
      lastDeliveredSeq: count(row.lastDeliveredSeq),
    })),
    configPath: text(body?.configPath),
  };
}

export async function getIm(client?: AgentClient): Promise<ImReport> {
  return parseImReport(await http(client).getJson<unknown>('/api/periphery/im'));
}

export async function upsertImConnector(
  name: string,
  input: ImConnectorInput,
  client?: AgentClient,
): Promise<void> {
  await http(client).putJson(`/api/periphery/im/connectors/${encodeURIComponent(name)}`, input);
}

export async function removeImConnector(name: string, client?: AgentClient): Promise<void> {
  await http(client).deleteJson(`/api/periphery/im/connectors/${encodeURIComponent(name)}`);
}

export interface ImSendResult {
  delivered: boolean;
  status: number;
}

export async function sendIm(
  connector: string,
  chatId: string,
  message: string,
  client?: AgentClient,
): Promise<ImSendResult> {
  const answer = await http(client).postJson<unknown>('/api/periphery/im/send', {
    connector,
    chatId,
    text: message,
  });
  const row = asRecord(answer);
  return { delivered: flag(row?.delivered), status: count(row?.status) };
}

export interface ImPollResult {
  delivered: number;
  chatsChecked: number;
  errors: string[];
}

export async function pollIm(client?: AgentClient): Promise<ImPollResult> {
  const answer = await http(client).postJson<unknown>('/api/periphery/im/poll', {});
  const row = asRecord(answer);
  const errors = Array.isArray(row?.errors)
    ? (row.errors as unknown[]).map((item) => String(item))
    : [];
  return {
    delivered: count(row?.delivered),
    chatsChecked: count(row?.chatsChecked),
    errors,
  };
}

// ---- shares ---------------------------------------------------------------

export interface ShareRow {
  id: string;
  sessionId: string;
  label: string;
  tier: 'view' | 'chat';
  readOnly: boolean;
  canChat: boolean;
  createdAt: number;
  expiresAt: number;
  revoked: boolean;
  expired: boolean;
  url: string;
}

export interface ShareCreated extends ShareRow {
  token: string;
}

export interface ShareInput {
  sessionId: string;
  ttlSecs?: number;
  label?: string;
  tier?: 'view' | 'chat';
}

function parseShare(value: Record<string, unknown>): ShareRow {
  const tier = text(value.tier) === 'chat' ? 'chat' : 'view';
  return {
    id: text(value.id),
    sessionId: text(value.sessionId),
    label: text(value.label),
    tier,
    readOnly: flag(value.readOnly, tier === 'view'),
    canChat: flag(value.canChat, tier === 'chat'),
    createdAt: count(value.createdAt),
    expiresAt: count(value.expiresAt),
    revoked: flag(value.revoked),
    expired: flag(value.expired),
    url: text(value.url),
  };
}

export function parseShareList(value: unknown): ShareRow[] {
  return rows(value, 'shares').map(parseShare);
}

export async function getShares(client?: AgentClient): Promise<ShareRow[]> {
  return parseShareList(await http(client).getJson<unknown>('/api/periphery/shares'));
}

export async function createShare(input: ShareInput, client?: AgentClient): Promise<ShareCreated> {
  const answer = await http(client).postJson<unknown>('/api/periphery/shares', input);
  const row = asRecord(answer) ?? {};
  return { ...parseShare(row), token: text(row.token) };
}

export async function revokeShare(id: string, client?: AgentClient): Promise<void> {
  await http(client).deleteJson(`/api/periphery/shares/${encodeURIComponent(id)}`);
}

export function sharePageUrl(token: string): string {
  if (typeof location === 'undefined') return `#/share/${encodeURIComponent(token)}`;
  return `${location.origin}${location.pathname}#/share/${encodeURIComponent(token)}`;
}

// ---- voice ----------------------------------------------------------------

export interface VoiceAvailability {
  phase: string;
  reason?: string;
  message?: string;
}

export interface VoiceDownloadFailure {
  resource: string;
  source: string;
  reason: string;
  code?: number;
  status?: number;
}

export interface VoicePreparation {
  phase: string;
  reason?: string;
  message?: string;
  resource?: string;
  completedBytes: number;
  totalBytes: number;
  step?: string;
  steps: string[];
  download?: VoiceDownloadFailure;
}

export interface VoiceSttProvider {
  id: string;
  name: string;
  kind: string;
  location: 'cloud' | 'host-local';
  enabled: boolean;
  languages: string[];
  availability: VoiceAvailability;
  preparation: VoicePreparation;
  capabilities: {
    maxBytes: number;
    maxDurationSeconds: number;
    timeoutMs: number;
    streaming: boolean;
    sendsCanonicalWave: boolean;
  };
  config: Record<string, unknown>;
  downloadSources: string[];
  setupEstimate?: {
    recommendedDiskBytes: number;
    expectedMemoryBytes: number;
    minimumMinutes: number;
    maximumMinutes: number;
  };
}

export interface VoiceTtsProvider {
  id: string;
  name: string;
  kind: string;
  location: 'cloud' | 'host-local';
  enabled: boolean;
  availability: VoiceAvailability;
  audio: { encoding: string; sampleRate: number };
  maxCharacters: number;
  voices: string[];
  voice: string;
  config: Record<string, unknown>;
}

export interface VoiceSttSelection {
  mode: 'auto' | 'explicit' | string;
  providerId: string;
  language: string;
  effectiveLanguage: string;
  ready: boolean;
  reason?: string;
  message?: string;
}

export interface VoiceSttStatus {
  providers: VoiceSttProvider[];
  selection: VoiceSttSelection;
  preference: string;
  language: string;
  autoOrder: string[];
}

export interface VoiceTtsStatus {
  providers: VoiceTtsProvider[];
  preference: string;
  selected: string;
  mode: string;
  ready: boolean;
  reason?: string;
  message?: string;
  voice: string;
  autoOrder: string[];
}

export interface VoiceStatus {
  configured: boolean;
  hint?: string;
  maxBytes: number;
  accepts: string[];
  tempDir: string;
  stt?: VoiceSttStatus;
  tts?: VoiceTtsStatus;
}

function stringList(value: unknown): string[] {
  return Array.isArray(value)
    ? (value as unknown[]).filter((item): item is string => typeof item === 'string')
    : [];
}

function parseVoiceAvailability(value: unknown): VoiceAvailability {
  const row = asRecord(value);
  const phase = text(row?.phase) || 'unavailable';
  return {
    phase,
    ...(optionalText(row?.reason) ? { reason: optionalText(row?.reason) } : {}),
    ...(optionalText(row?.message) ? { message: optionalText(row?.message) } : {}),
  };
}

function parseVoicePreparation(value: unknown): VoicePreparation {
  const row = asRecord(value);
  const downloadRow = asRecord(row?.download);
  const download = downloadRow
    ? {
        resource: text(downloadRow.resource),
        source: text(downloadRow.source),
        reason: text(downloadRow.reason),
        ...(typeof downloadRow.code === 'number' ? { code: downloadRow.code } : {}),
        ...(typeof downloadRow.status === 'number' ? { status: downloadRow.status } : {}),
      }
    : undefined;
  return {
    phase: text(row?.phase) || 'unprepared',
    ...(optionalText(row?.reason) ? { reason: optionalText(row?.reason) } : {}),
    ...(optionalText(row?.message) ? { message: optionalText(row?.message) } : {}),
    ...(optionalText(row?.resource) ? { resource: optionalText(row?.resource) } : {}),
    completedBytes: count(row?.completedBytes),
    totalBytes: count(row?.totalBytes),
    ...(optionalText(row?.step) ? { step: optionalText(row?.step) } : {}),
    steps: stringList(row?.steps),
    ...(download ? { download } : {}),
  };
}

function parseRecordMap(value: unknown): Record<string, unknown> {
  return asRecord(value) ?? {};
}

function parseVoiceSttProvider(value: Record<string, unknown>): VoiceSttProvider {
  const capabilities = asRecord(value.capabilities);
  const estimate = asRecord(value.setupEstimate);
  return {
    id: text(value.id),
    name: text(value.name),
    kind: text(value.kind),
    location: text(value.location) === 'host-local' ? 'host-local' : 'cloud',
    enabled: flag(value.enabled, true),
    languages: stringList(value.languages),
    availability: parseVoiceAvailability(value.availability),
    preparation: parseVoicePreparation(value.preparation),
    capabilities: {
      maxBytes: count(capabilities?.maxBytes),
      maxDurationSeconds: count(capabilities?.maxDurationSeconds),
      timeoutMs: count(capabilities?.timeoutMs),
      streaming: flag(capabilities?.streaming),
      sendsCanonicalWave: flag(capabilities?.sendsCanonicalWave, true),
    },
    config: parseRecordMap(value.config),
    downloadSources: stringList(value.downloadSources),
    ...(estimate
      ? {
          setupEstimate: {
            recommendedDiskBytes: count(estimate.recommendedDiskBytes),
            expectedMemoryBytes: count(estimate.expectedMemoryBytes),
            minimumMinutes: count(estimate.minimumMinutes),
            maximumMinutes: count(estimate.maximumMinutes),
          },
        }
      : {}),
  };
}

function parseVoiceTtsProvider(value: Record<string, unknown>): VoiceTtsProvider {
  const audio = asRecord(value.audio);
  return {
    id: text(value.id),
    name: text(value.name),
    kind: text(value.kind),
    location: text(value.location) === 'host-local' ? 'host-local' : 'cloud',
    enabled: flag(value.enabled, true),
    availability: parseVoiceAvailability(value.availability),
    audio: {
      encoding: text(audio?.encoding) || 'pcm-s16le',
      sampleRate: count(audio?.sampleRate) || 24_000,
    },
    maxCharacters: count(value.maxCharacters),
    voices: stringList(value.voices),
    voice: text(value.voice),
    config: parseRecordMap(value.config),
  };
}

function parseVoiceSttStatus(value: unknown): VoiceSttStatus | undefined {
  const row = asRecord(value);
  if (row === null) return undefined;
  const selectionRow = asRecord(row.selection);
  const providers = Array.isArray(row.providers)
    ? row.providers
        .map(asRecord)
        .filter((item): item is Record<string, unknown> => item !== null)
        .map(parseVoiceSttProvider)
    : [];
  return {
    providers,
    selection: {
      mode: text(selectionRow?.mode) || 'auto',
      providerId: text(selectionRow?.providerId),
      language: text(selectionRow?.language) || 'auto',
      effectiveLanguage: text(selectionRow?.effectiveLanguage) || 'auto',
      ready: flag(selectionRow?.ready),
      ...(optionalText(selectionRow?.reason) ? { reason: optionalText(selectionRow?.reason) } : {}),
      ...(optionalText(selectionRow?.message) ? { message: optionalText(selectionRow?.message) } : {}),
    },
    preference: text(row.preference) || 'auto',
    language: text(row.language) || 'auto',
    autoOrder: stringList(row.autoOrder),
  };
}

function parseVoiceTtsStatus(value: unknown): VoiceTtsStatus | undefined {
  const row = asRecord(value);
  if (row === null) return undefined;
  const providers = Array.isArray(row.providers)
    ? row.providers
        .map(asRecord)
        .filter((item): item is Record<string, unknown> => item !== null)
        .map(parseVoiceTtsProvider)
    : [];
  return {
    providers,
    preference: text(row.preference) || 'auto',
    selected: text(row.selected),
    mode: text(row.mode) || 'auto',
    ready: flag(row.ready),
    ...(optionalText(row.reason) ? { reason: optionalText(row.reason) } : {}),
    ...(optionalText(row.message) ? { message: optionalText(row.message) } : {}),
    voice: text(row.voice),
    autoOrder: stringList(row.autoOrder),
  };
}

export function parseVoiceStatus(value: unknown): VoiceStatus {
  const row = asRecord(value);
  const stt = parseVoiceSttStatus(row?.stt);
  const tts = parseVoiceTtsStatus(row?.tts);
  return {
    configured: flag(row?.configured),
    ...(optionalText(row?.hint) ? { hint: optionalText(row?.hint) } : {}),
    maxBytes: count(row?.maxBytes),
    accepts: stringList(row?.accepts),
    tempDir: text(row?.tempDir),
    ...(stt !== undefined ? { stt } : {}),
    ...(tts !== undefined ? { tts } : {}),
  };
}

export async function getVoiceStatus(client?: AgentClient): Promise<VoiceStatus> {
  return parseVoiceStatus(await http(client).getJson<unknown>('/api/periphery/voice'));
}

export interface VoiceTranscribeOptions {
  providerId?: string;
  language?: string;
}

function looksLikeClient(value: unknown): value is AgentClient {
  return typeof value === 'object' && value !== null && typeof (value as AgentClient).postJson === 'function';
}

export async function transcribeVoice(
  audioBase64: string,
  mimeType: string,
  optionsOrClient?: VoiceTranscribeOptions | AgentClient,
  client?: AgentClient,
): Promise<string> {
  const options: VoiceTranscribeOptions =
    optionsOrClient !== undefined && !looksLikeClient(optionsOrClient) ? optionsOrClient : {};
  const actualClient = looksLikeClient(optionsOrClient) ? optionsOrClient : client;
  const body: Record<string, unknown> = { audioBase64, mimeType };
  if (options.providerId !== undefined && options.providerId !== '' && options.providerId !== 'auto') {
    body.providerId = options.providerId;
  }
  if (options.language !== undefined && options.language !== '' && options.language !== 'auto') {
    body.language = options.language;
  }
  const answer = await http(actualClient).postJson<unknown>('/api/periphery/voice/transcribe', body);
  return text(asRecord(answer)?.text);
}

export interface VoicePreferencesInput {
  stt?: { providerId?: string; language?: string };
  tts?: { providerId?: string; voice?: string };
}

export async function saveVoicePreferences(
  input: VoicePreferencesInput,
  client?: AgentClient,
): Promise<VoiceStatus> {
  return parseVoiceStatus(await http(client).putJson<unknown>('/api/periphery/voice/preferences', input));
}

export type VoiceScope = 'stt' | 'tts';

export async function upsertVoiceProvider(
  scope: VoiceScope,
  id: string,
  provider: Record<string, unknown>,
  client?: AgentClient,
): Promise<VoiceStatus> {
  return parseVoiceStatus(
    await http(client).putJson<unknown>(
      `/api/periphery/voice/providers/${scope}/${encodeURIComponent(id)}`,
      provider,
    ),
  );
}

export async function deleteVoiceProvider(
  scope: VoiceScope,
  id: string,
  client?: AgentClient,
): Promise<VoiceStatus> {
  return parseVoiceStatus(
    await http(client).deleteJson<unknown>(
      `/api/periphery/voice/providers/${scope}/${encodeURIComponent(id)}`,
    ),
  );
}

export async function prepareVoiceProvider(
  providerId: string,
  downloadSource?: string,
  client?: AgentClient,
): Promise<VoicePreparation> {
  const body: Record<string, unknown> = { providerId };
  if (downloadSource !== undefined && downloadSource !== '') body.downloadSource = downloadSource;
  const answer = await http(client).postJson<unknown>('/api/periphery/voice/stt/prepare', body);
  return parseVoicePreparation(asRecord(answer)?.preparation);
}

export async function cancelVoicePrepare(
  providerId: string,
  client?: AgentClient,
): Promise<VoicePreparation> {
  const answer = await http(client).postJson<unknown>('/api/periphery/voice/stt/cancel', { providerId });
  return parseVoicePreparation(asRecord(answer)?.preparation);
}

export interface VoiceSynthesisRequest {
  text: string;
  providerId?: string;
  voice?: string;
}

export interface VoiceSynthesisResult {
  audioBase64: string;
  sampleRate: number;
  providerId: string;
  voice: string;
  bytes: number;
  characters: number;
}

export function parseVoiceSynthesis(value: unknown): VoiceSynthesisResult {
  const row = asRecord(value);
  return {
    audioBase64: text(row?.audioBase64),
    sampleRate: count(row?.sampleRate) || 24_000,
    providerId: text(row?.providerId),
    voice: text(row?.voice),
    bytes: count(row?.bytes),
    characters: count(row?.characters),
  };
}

export async function synthesizeVoice(
  request: VoiceSynthesisRequest,
  client?: AgentClient,
): Promise<VoiceSynthesisResult> {
  const body: Record<string, unknown> = { text: request.text };
  if (request.providerId !== undefined && request.providerId !== '' && request.providerId !== 'auto') {
    body.providerId = request.providerId;
  }
  if (request.voice !== undefined && request.voice !== '') body.voice = request.voice;
  return parseVoiceSynthesis(await http(client).postJson<unknown>('/api/periphery/voice/tts', body));
}

// ---- forge bindings -------------------------------------------------------

export interface ForgeBinding {
  id: string;
  provider: string;
  repo: string;
  number: number;
  url: string;
  api: string;
  sessionId: string;
  title: string;
  state: string;
  draft: boolean;
  sourceBranch: string;
  targetBranch: string;
  author: string;
  mergeable?: string;
  createdAt: number;
  updatedAt: number;
  lastCheckedAt?: number;
  lastError?: string;
}

export interface ForgeReport {
  bindings: ForgeBinding[];
  configPath: string;
}

function parseBinding(value: Record<string, unknown>): ForgeBinding {
  return {
    id: text(value.id),
    provider: text(value.provider),
    repo: text(value.repo),
    number: count(value.number),
    url: text(value.url),
    api: text(value.api),
    sessionId: text(value.sessionId),
    title: text(value.title),
    state: text(value.state),
    draft: flag(value.draft),
    sourceBranch: text(value.sourceBranch),
    targetBranch: text(value.targetBranch),
    author: text(value.author),
    ...(optionalText(value.mergeable) ? { mergeable: optionalText(value.mergeable) } : {}),
    createdAt: count(value.createdAt),
    updatedAt: count(value.updatedAt),
    ...(typeof value.lastCheckedAt === 'number' ? { lastCheckedAt: value.lastCheckedAt } : {}),
    ...(optionalText(value.lastError) ? { lastError: optionalText(value.lastError) } : {}),
  };
}

export function parseForgeReport(value: unknown): ForgeReport {
  return {
    bindings: rows(value, 'bindings').map(parseBinding),
    configPath: text(asRecord(value)?.configPath),
  };
}

export async function getForge(client?: AgentClient): Promise<ForgeReport> {
  return parseForgeReport(await http(client).getJson<unknown>('/api/periphery/forge/bindings'));
}

export interface ForgeBindInput {
  url: string;
  sessionId?: string;
  provider?: 'auto' | 'github' | 'gitlab';
  api?: string;
  title?: string;
}

export async function bindForge(input: ForgeBindInput, client?: AgentClient): Promise<ForgeBinding | null> {
  const answer = await http(client).postJson<unknown>('/api/periphery/forge/bindings', input);
  const row = asRecord(asRecord(answer)?.binding);
  return row === null ? null : parseBinding(row);
}

export async function refreshForge(id: string, client?: AgentClient): Promise<ForgeBinding | null> {
  const answer = await http(client).postJson<unknown>(
    `/api/periphery/forge/bindings/${encodeURIComponent(id)}/refresh`,
    {},
  );
  const row = asRecord(asRecord(answer)?.binding);
  return row === null ? null : parseBinding(row);
}

export async function refreshAllForge(
  client?: AgentClient,
): Promise<{ checked: number; refreshed: number; errors: string[] }> {
  const answer = await http(client).postJson<unknown>('/api/periphery/forge/refresh', {});
  const row = asRecord(answer);
  return {
    checked: count(row?.checked),
    refreshed: count(row?.refreshed),
    errors: Array.isArray(row?.errors) ? (row.errors as unknown[]).map((item) => String(item)) : [],
  };
}

export async function removeForge(id: string, client?: AgentClient): Promise<void> {
  await http(client).deleteJson(`/api/periphery/forge/bindings/${encodeURIComponent(id)}`);
}

// ---- desktop computer policy ---------------------------------------------

export interface ComputerPolicy {
  mode: 'allow-all' | 'allowlist';
  allowedApps: string[];
  allowedWindows: string[];
  authorizedApps: string[];
  authorizedWindows: string[];
  allowSystemInput: boolean;
}

export interface ComputerActivity {
  ts: number;
  action: string;
  target: string;
  allowed: boolean;
  reason: string;
  callId: string;
}

export interface ComputerReport {
  policy: ComputerPolicy;
  activity: ComputerActivity[];
  mode: string;
}

function parsePolicy(value: unknown): ComputerPolicy {
  const row = asRecord(value);
  const strings = (raw: unknown): string[] =>
    Array.isArray(raw) ? raw.filter((item): item is string => typeof item === 'string') : [];
  return {
    mode: text(row?.mode) === 'allowlist' ? 'allowlist' : 'allow-all',
    allowedApps: strings(row?.allowedApps),
    allowedWindows: strings(row?.allowedWindows),
    authorizedApps: strings(row?.authorizedApps),
    authorizedWindows: strings(row?.authorizedWindows),
    allowSystemInput: flag(row?.allowSystemInput, false),
  };
}

export function parseComputerReport(value: unknown): ComputerReport {
  const body = asRecord(value);
  const policy = parsePolicy(body?.policy);
  return {
    policy,
    activity: rows(value, 'activity').map((row) => ({
      ts: count(row.ts),
      action: text(row.action),
      target: text(row.target),
      allowed: flag(row.allowed),
      reason: text(row.reason),
      callId: text(row.callId),
    })),
    mode: text(body?.mode),
  };
}

export async function getComputer(client?: AgentClient): Promise<ComputerReport> {
  return parseComputerReport(await http(client).getJson<unknown>('/api/periphery/computer'));
}

export async function saveComputerPolicy(
  policy: ComputerPolicy,
  client?: AgentClient,
): Promise<ComputerPolicy> {
  const answer = await http(client).putJson<unknown>('/api/periphery/computer/policy', policy);
  return parsePolicy(asRecord(answer)?.policy);
}

export async function clearComputerActivity(client?: AgentClient): Promise<void> {
  await http(client).deleteJson('/api/periphery/computer/activity');
}

// ---- public share viewer --------------------------------------------------

export interface ShareEventRow {
  seq: number;
  type: string;
  text: string;
}

export interface PublicShareSnapshot {
  tier: 'view' | 'chat';
  readOnly: boolean;
  canChat: boolean;
  share: ShareRow;
  sessionTitle: string;
  events: ShareEventRow[];
  lastSeq: number;
  servedAt: number;
}

function eventText(payload: Record<string, unknown> | null): string {
  if (payload === null) return '';
  const direct = text(payload.text);
  if (direct !== '') return direct;
  const content = payload.content;
  if (typeof content === 'string') return content;
  if (Array.isArray(content)) {
    return content
      .map((part) => {
        const row = asRecord(part);
        return text(row?.text);
      })
      .filter((value) => value !== '')
      .join('\n');
  }
  return '';
}

export function parseShareSnapshot(value: unknown): PublicShareSnapshot {
  const body = asRecord(value) ?? {};
  const share = parseShare(asRecord(body.share) ?? {});
  const tier = text(body.tier) === 'chat' ? 'chat' : share.tier;
  const session = asRecord(body.session);
  const sessionInner = asRecord(session?.session) ?? session;
  const events: ShareEventRow[] = [];
  const rawEvents = Array.isArray(body.events) ? body.events : [];
  for (const raw of rawEvents) {
    const row = asRecord(raw);
    if (row === null) continue;
    const type = text(row.type);
    const message = eventText(asRecord(row.payload));
    if (type !== 'user/message' && type !== 'assistant/message') continue;
    if (message.trim() === '') continue;
    events.push({ seq: count(row.seq), type, text: message });
  }
  return {
    tier,
    readOnly: flag(body.readOnly, tier === 'view'),
    canChat: flag(body.canChat, tier === 'chat'),
    share,
    sessionTitle: text(sessionInner?.title),
    events,
    lastSeq: count(body.lastSeq),
    servedAt: count(body.servedAt),
  };
}

export async function getPublicShare(token: string, client?: AgentClient): Promise<PublicShareSnapshot> {
  const anonymous = client ?? new AgentClient({ baseUrl: '', token: '' });
  return parseShareSnapshot(await anonymous.getJson<unknown>(`/api/shares/${encodeURIComponent(token)}`));
}

export async function postPublicShareMessage(
  token: string,
  message: string,
  client?: AgentClient,
): Promise<{ accepted: boolean; seq: number }> {
  const anonymous = client ?? new AgentClient({ baseUrl: '', token: '' });
  const answer = await anonymous.postJson<unknown>(
    `/api/shares/${encodeURIComponent(token)}/messages`,
    { text: message },
  );
  const row = asRecord(answer);
  return { accepted: flag(row?.accepted), seq: count(row?.seq) };
}
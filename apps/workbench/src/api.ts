/**
 * crypto.randomUUID() is only available in secure contexts and newer browsers.
 * AF must remain usable when the workbench is opened through a plain-HTTP LAN
 * address, so fall back to getRandomValues / Math.random.
 */
export function clientId(prefix = 'id'): string {
  const c = globalThis.crypto as Crypto | undefined;
  if (c?.randomUUID) {
    try {
      return `${prefix}-${c.randomUUID()}`;
    } catch {
      /* fall through */
    }
  }
  if (c?.getRandomValues) {
    const bytes = new Uint8Array(12);
    c.getRandomValues(bytes);
    return `${prefix}-${Array.from(bytes, (b) => b.toString(16).padStart(2, '0')).join('')}`;
  }
  return `${prefix}-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`;
}

export class ApiError extends Error {
  status: number;
  code?: string;
  constructor(status: number, message: string, code?: string, public details?: unknown) {
    super(message);
    this.status = status;
    this.code = code;
  }
}

async function parse(res: Response) {
  const text = await res.text();
  try {
    return text ? JSON.parse(text) : null;
  } catch {
    return text;
  }
}

export async function api<T = any>(path: string, init: RequestInit & { json?: unknown } = {}): Promise<T> {
  const { json, ...rest } = init;
  const res = await fetch(path, {
    ...rest,
    headers: {
      ...(json !== undefined ? { 'content-type': 'application/json' } : {}),
      ...(rest.headers ?? {}),
    },
    body: json !== undefined ? JSON.stringify(json) : rest.body,
  });
  const data = await parse(res);
  if (!res.ok) throw new ApiError(res.status, data?.message ?? `HTTP ${res.status}`, data?.code, data?.details);
  return data as T;
}

export const getMeta = () => api('/api/meta');
export const getSettings = () => api('/api/settings');
export const updateSettings = (body: { modelProfile?: string; disabledRoles?: string[] }) =>
  api('/api/settings', { method: 'PUT', json: body });
export const addModelProfile = (body: { id: string; provider: string; name: string; maxTokens?: number; contextWindow?: number }) =>
  api('/api/settings/profiles', { method: 'POST', json: body });
export const updateModelProfile = (
  profileId: string,
  body: { name?: string; maxTokens?: number; contextWindow?: number },
) =>
  api(`/api/settings/profiles/${encodeURIComponent(profileId)}`, { method: 'PUT', json: body });
export const deleteModelProfile = (profileId: string) =>
  api(`/api/settings/profiles/${encodeURIComponent(profileId)}`, { method: 'DELETE' });
export const addProvider = (body: {
  id: string;
  name: string;
  baseUrl?: string;
  apiKey?: string;
  api?: string;
  models?: string[];
}) => api('/api/settings/providers', { method: 'POST', json: body });
export const discoverModels = (body: {
  baseUrl?: string;
  apiKey?: string;
  api?: string;
  providerId?: string;
}) => api<{ models: Array<{ id: string; name: string }> }>('/api/settings/providers/discover', { method: 'POST', json: body });
export const updateProvider = (
  id: string,
  body: { name?: string; baseUrl?: string; apiKey?: string; api?: string },
) => api(`/api/settings/providers/${encodeURIComponent(id)}`, { method: 'PUT', json: body });
export const deleteProvider = (id: string) =>
  api(`/api/settings/providers/${encodeURIComponent(id)}`, { method: 'DELETE' });
export const saveAgentSettings = (id: string, body: import('./types').AgentSettingsInput) =>
  api(`/api/settings/agents/${encodeURIComponent(id)}`, { method: 'PUT', json: body });
export const saveAgentDisplayColor = (id: string, color: string | null) =>
  api<import('./types').SettingsData>(`/api/settings/agents/${encodeURIComponent(id)}/color`, { method: 'PUT', json: { color } });
export const createAgentSettings = (body: import('./types').AgentSettingsInput & { id: string }) =>
  api('/api/settings/agents', { method: 'POST', json: body });
export const deleteAgentSettings = (id: string) =>
  api(`/api/settings/agents/${encodeURIComponent(id)}`, { method: 'DELETE' });
export const getSession = (includeHidden = false) => api(`/api/session${includeHidden ? '?includeHidden=1' : ''}`);
export type LoginInput = { userId?: string; username?: string; password?: string };
export const login = (input: LoginInput | string) =>
  api('/api/session/login', { method: 'POST', json: typeof input === 'string' ? { userId: input } : input });
export const register = (input: { username: string; password: string; name?: string }) =>
  api('/api/session/register', { method: 'POST', json: input });
export const logout = () => api('/api/session/logout', { method: 'POST' });
export const createTask = (title: string, goal: string, scenarioRevisionId?: string, rerunOfTaskId?: string) =>
  api('/api/tasks', { method: 'POST', json: {
    title,
    goal,
    ...(scenarioRevisionId ? { scenarioRevisionId } : {}),
    ...(rerunOfTaskId ? { rerunOfTaskId } : {}),
  }, headers: { 'idempotency-key': clientId('task') } });
export const getTask = (taskId: string, view: boolean | 'detail' | 'run' | 'summary' = false, signal?: AbortSignal) =>
  api<import('./types').TaskView>(`/api/tasks/${taskId}${typeof view === 'string' ? `?view=${view}` : view ? '?view=chat' : ''}`, { signal });
export const getTaskThinking = (taskId: string, ids: string[], signal?: AbortSignal) =>
  api<{ items: Record<string, string | null> }>(
    `/api/tasks/${encodeURIComponent(taskId)}/thinking?ids=${encodeURIComponent(ids.join(','))}`,
    { signal },
  );
export const getTaskScenarioRevisions = (taskId: string) =>
  api<{ revisions: import('./types').ScenarioRevision[] }>(`/api/tasks/${encodeURIComponent(taskId)}/scenario-revisions`);
export const sendMessage = (taskId: string, content: string, targetRole = 'main') =>
  api(`/api/tasks/${taskId}/messages`, {
    method: 'POST',
    json: { content, clientMessageId: clientId('msg'), ...(targetRole !== 'main' ? { targetRole } : {}) },
  });
export const answerRequest = (
  taskId: string,
  requestId: string,
  body: { value?: string; decision?: 'approve' | 'reject'; note?: string },
) => api(`/api/tasks/${taskId}/requests/${requestId}/answer`, { method: 'POST', json: { ...body, answerId: clientId('ans') } });
export const stopTask = (taskId: string) => api(`/api/tasks/${taskId}/stop`, { method: 'POST' });
export const recoverTask = (taskId: string) => api(`/api/tasks/${taskId}/recover`, { method: 'POST' });
export const recoverExecution = (taskId: string, executionId: string, mode: 'review' | 'redelegate' | 'main' | 'skip') =>
  api(`/api/tasks/${taskId}/executions/${executionId}/recover`, { method: 'POST', json: { mode } });
export const deleteTask = (taskId: string) => api(`/api/tasks/${taskId}`, { method: 'DELETE' });
export const hideTask = (taskId: string) => api(`/api/tasks/${taskId}/hide`, { method: 'POST' });
export const unhideTask = (taskId: string) => api(`/api/tasks/${taskId}/unhide`, { method: 'POST' });
export type ConfirmationReceipt = {
  task: { id: string; status: string; updatedAt: string };
  cursor: number;
  reportReview: { versionId: string; state: 'pending' | 'confirmed' | 'superseded' } | null;
};
export const confirmReport = (taskId: string, reportVersionId: string) =>
  api<ConfirmationReceipt>(`/api/tasks/${taskId}/report/confirm`, { method: 'POST', json: { reportVersionId } });
export const exportAudit = (taskId: string) => api(`/api/tasks/${taskId}/audit-exports`, { method: 'POST' });
export const getLineage = (taskId: string, findingId: string) => api(`/api/tasks/${taskId}/findings/${findingId}/lineage`);
export const getArchives = (taskId: string) => api(`/api/tasks/${taskId}/archives`);

export async function uploadMaterial(taskId: string, file: File, options?: { targetArtifactId?:string; originUrl?:string; docType?:string; clientMaterialId?:string }) {
  const form = new FormData();
  form.append('file', file);
  form.append('clientMaterialId', options?.clientMaterialId || `${file.name}:${file.size}:${file.lastModified}`);
  if(options?.targetArtifactId)form.append('targetArtifactId',options.targetArtifactId);
  if(options?.originUrl)form.append('originUrl',options.originUrl);
  if(options?.docType)form.append('docType',options.docType);
  const res = await fetch(`/api/tasks/${taskId}/materials`, { method: 'POST', body: form });
  const data = await parse(res);
  if (!res.ok) throw new ApiError(res.status, data?.message ?? 'upload failed', data?.code);
  return data;
}


/* ------------------------------ scenario ------------------------------ */
export const getScenario = () => api<import('./types').ScenarioWorkspaceState>('/api/scenario');
export const getScenarioRevisionDiff = (revisionId: string) =>
  api<import('./types').ScenarioRevisionDiff>(`/api/scenario/revisions/${encodeURIComponent(revisionId)}/diff`);
export const createScenarioSession = () => api('/api/scenario/session', { method: 'POST' });
export const answerScenarioRequest = (
  requestId: string,
  body: { value?: string; selected?: string[]; decision?: string; note?: string },
) =>
  api(`/api/scenario/requests/${encodeURIComponent(requestId)}/answer`, {
    method: 'POST',
    json: { ...body, answerId: clientId('ans') },
  });
export const recoverScenario = () => api('/api/scenario/recover', { method: 'POST' });
export const sendScenarioMessage = (content: string) =>
  api('/api/scenario/messages', { method: 'POST', json: { content, clientMessageId: clientId('scnmsg') } });
export async function uploadScenarioSource(file: File) {
  const form = new FormData();
  form.append('file', file);
  form.append('clientSourceId', `${file.name}:${file.size}:${file.lastModified}`);
  const res = await fetch('/api/scenario/sources', { method: 'POST', body: form });
  const data = await parse(res);
  if (!res.ok) throw new ApiError(res.status, data?.message ?? 'upload failed', data?.code);
  return data;
}
export const excludeScenarioSource = (id: string, excluded = true) =>
  api(`/api/scenario/sources/${encodeURIComponent(id)}/exclude`, { method: 'POST', json: { excluded } });
export const createScenarioDraft = () => api('/api/scenario/drafts', { method: 'POST' });
export const getScenarioPreview = (draftId: string) =>
  api<import('./types').ScenarioPreview>(`/api/scenario/drafts/${encodeURIComponent(draftId)}/preview`);
export const patchScenarioDraft = (
  draftId: string,
  baseSeq: number,
  patch: unknown,
  manual = true,
) =>
  api(`/api/scenario/drafts/${encodeURIComponent(draftId)}`, {
    method: 'PATCH',
    json: { baseSeq, patch, manual },
  });
export const getScenarioDiff = (draftId: string) =>
  api(`/api/scenario/drafts/${encodeURIComponent(draftId)}/diff`);
export const applyScenarioDraft = (draftId: string, baseSeq: number, previewDigest: string) =>
  api(`/api/scenario/drafts/${encodeURIComponent(draftId)}/apply`, {
    method: 'POST',
    json: { baseSeq, previewDigest, idempotencyKey: clientId('apply') },
  });
export async function uploadScenarioExtension(file: File, id?: string) {
  const form = new FormData();
  form.append('file', file);
  if (id) form.append('id', id);
  const res = await fetch('/api/scenario/extensions', { method: 'POST', body: form });
  const data = await parse(res);
  if (!res.ok) throw new ApiError(res.status, data?.message ?? 'upload failed', data?.code);
  return data;
}
export const verifyModelProfile = (profileId: string) =>
  api(`/api/settings/profiles/${encodeURIComponent(profileId)}/verify`, { method: 'POST', json: {} });
export const createScenarioConnection = (body: {
  name: string;
  pluginId: string;
  connectionType: string;
  baseUrl: string;
  headers?: Record<string, string>;
  credential?: string;
}) => api('/api/scenario/connections', { method: 'POST', json: body });
export const verifyScenarioConnection = (id: string) =>
  api(`/api/scenario/connections/${encodeURIComponent(id)}/verify`, { method: 'POST' });
export const revokeScenarioConnection = (id: string) =>
  api(`/api/scenario/connections/${encodeURIComponent(id)}/revoke`, { method: 'POST' });


export const getDomain = () => api<import('./types').DomainView>('/api/domain');
export const openDomainReview = () => api<import('./types').DomainReviewDraft>('/api/domain/review', { method: 'POST' });
export const correctDomainReview = (draftId: string, baseSeq: number, changes: import('./types').DomainFieldChange[], reviews: Array<{ id: string; choice: string; text?: string; confirmed: boolean }>) =>
  api<import('./types').DomainReviewDraft>(`/api/domain/review/${encodeURIComponent(draftId)}`, { method: 'PATCH', json: { baseSeq, changes, reviews } });
export const stageDomainBuild = (packages: string[]) =>
  api<import('./types').ScenarioPreview>('/api/domain/build', { method: 'POST', json: { packages } });
export const confirmDomainItems = (
  ids: string[],
  patch: { status?: 'confirmed' | 'pending'; authority?: 'A' | 'B' | 'C'; note?: string },
) =>
  api<{ revisionId: string; previousRevisionId: string; updated: number }>('/api/domain/confirm', {
    method: 'POST',
    json: { ids, ...patch },
  });

export const setDomainPolicy = (body: {
  primaryHosts: string[];
  nonEvidenceHosts: string[];
  primaryDocTypes: string[];
  materialDefault: string;
}) =>
  api<{ revisionId: string; primaryHosts: number; nonEvidenceHosts: number }>('/api/domain/policy', {
    method: 'POST',
    json: body,
  });

export interface ScenarioSourceView {
  id: string;
  name: string;
  state: string;
  chars: number;
  createdAt: string;
  excluded: boolean;
}

export const readScenarioSource = (id: string, offset = 0, maxChars = 6000) =>
  api<{ sourceId: string; name: string; offset: number; totalChars: number; nextOffset: number | null; text: string }>(
    `/api/scenario/sources/${encodeURIComponent(id)}?offset=${offset}&maxChars=${maxChars}`,
  );

export const resumeStoppedTask = (taskId: string) => api(`/api/tasks/${taskId}/resume`, { method: 'POST' });

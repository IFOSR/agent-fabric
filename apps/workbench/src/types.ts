export interface Meta {
  projectId: string;
  scenario: { id: string; version: string; digest: string; roles: Array<{ id: string; tools: string[] }>; approvalRequired: string[]; limits: Record<string, number | null> };
  piMode: string;
  piInstalled?: boolean;
  piCommand?: string;
  runtime: string;
  model: { profile: string; provider: string | null; name: string | null; maxTokens: number | null; credentialSource: string };
  limits: Record<string, number | null>;
  devLogin: boolean;
  users: Array<{ id: string; name: string; permissions: string[] }>;
}

export interface Session {
  user: { id: string; name: string; permissions: string[] };
  tasks: Array<{ id: string; title: string; status: string; updatedAt: string; ownerId: string; scenarioId: string; hidden: boolean }>;
}

export interface Snapshot {
  reportReview?: { versionId: string; state: 'pending' | 'superseded' | 'confirmed' } | null;
  task: {
    id: string;
    title: string;
    goal: string;
    status: string;
    ownerId: string;
    requirementVersion: number;
    contextVersion: number;
    planVersion: number;
    stopEpoch: number;
    createdAt: string;
    updatedAt: string;
  };
  scenario: { id: string; version: string; digest: string; roles: string[] };
  plan: null | { version: number; nodes: Array<{ nodeId: string; title: string; assignee: string; status: string; deps: string[]; executionId: string | null }> };
  executions: Array<{
    id: string;
    role: string;
    status: string;
    runState: string;
    cleanupState: string;
    stage: string;
    owner: string;
    stageSince: string;
    planNodeId: string | null;
    generation: number;
    progress: null | { label: string; percent?: number; detail?: string; at: string; source: string };
    toolCalls: number;
    findings: number;
    error: string | null;
    pendingResultId: string | null;
    activity: Array<{ toolId: string; state: string; at: string; error: string | null; preview: string | null }>;
    createdAt: string;
    updatedAt: string;
    deadline: string | null;
  }>;
  messages: Array<{ id: string; sender: string; role: string; content: string; createdAt: string; executionId: string | null }>;
  requests: Array<{
    id: string;
    executionId: string;
    role: string | null;
    kind: 'question' | 'approval';
    status: string;
    title: string;
    body: string;
    options: string[];
    actionId: string | null;
    isCheckpoint: boolean;
    checkpointId: string | null;
    expiresAt: string;
    createdAt: string;
    answer: null | { value?: string; decision?: string; note?: string };
  }>;
  artifacts: Array<{
    id: string;
    kind: string;
    name: string;
    currentVersion: number;
    versions: Array<{ id: string; version: number; kind: string; name: string; digest: string; mime: string; size: number; createdAt: string; createdByRole: string | null; meta: any }>;
  }>;
  findings: Array<{
    id: string;
    key: string;
    title: string;
    statement: string;
    state: string;
    executionId: string;
    evidenceRefs: string[];
    resultId: string | null;
    role: string | null;
    evidence: Array<{ id: string; materialName: string; locator: any; quote: string; digest: string }>;
  }>;
  results: Array<{
    id: string;
    executionId: string;
    summary: string;
    requirementVersion: number;
    reviewState: string;
    unresolved: string[];
    createdAt: string;
    role: string | null;
  }>;
  usage: { modelCalls: number; inputTokens: number; outputTokens: number; cost: number; toolCalls: number; limits: Record<string, number | null> };
  audit: Array<{ recordId: string; seq: number; executionId: string | null; actor: { type: string; id: string; role?: string }; type: string; occurredAt: string; payload: any }>;
  cursor: number;
  access: { subjectId: string; permissions: string[] };
}


export interface SettingsData {
  scenarioId: string;
  scenarioVersion: string;
  modelProfile: string;
  disabledRoles: string[];
  providers: Array<{
    id: string;
    name: string;
    baseUrl?: string;
    api?: string;
    hasApiKey?: boolean;
    models?: string[];
  }>;
  availableSkills: Array<{ id: string; name: string; description: string }>;
  profiles: Array<{ id: string; provider: string; name: string; maxTokens: number }>;
  roles: Array<{
    id: string;
    name: string;
    description: string;
    enabled: boolean;
    tools: string[];
    skills: string[];
    prompt: string;
    isMain: boolean;
    modelProfile: string | null;
  }>;
  availableTools: string[];
}

export interface AgentSettingsInput {
  name: string;
  description: string;
  prompt: string;
  tools: string[];
  skills: string[];
  modelProfile: string | null;
  enabled: boolean;
}

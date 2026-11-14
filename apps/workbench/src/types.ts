export interface Meta {
  projectId: string;
  scenario: null | {
    id: string;
    version: string;
    digest: string;
    revisionId: string;
    business?: { name: string; goal: string };
    roles: Array<{ id: string; name?: string; enabled?: boolean; tools: string[] }>;
    approvalRequired: string[];
    limits: Record<string, number | null>;
    gaps?: string[];
  };
  readiness?: ScenarioReadiness;
  piMode?: string;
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
    allowedTools?: string[];
    toolCalls: number;
    findings: number;
    error: string | null;
    pendingResultId: string | null;
    activity: Array<{ toolId: string; state: string; at: string; error: string | null; preview: string | null }>;
    createdAt: string;
    updatedAt: string;
    deadline: string | null;
  }>;
  messages: Array<{ ordinal?: number; revision?: number; streamState?: 'streaming' | 'complete' | 'interrupted'; id: string; sender: string; role: string; content: string; thinking?: string | null; createdAt: string; executionId: string | null }>;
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
  domain: {
    revisionId: string;
    digest: string;
    packages: Array<{ id: string; version: string; digest: string; layers: string[] }>;
    knowledgeCount: number;
    skillCount: number;
    rules: Array<{
      id: string;
      category: string;
      check: string;
      metric: string;
      affects: string[];
      severity: string;
      effectiveSeverity: string;
      authority: string;
      status: string;
      required: boolean;
      businessMeaning: string;
      sourceRef: string;
      packageId: string;
      pass: number;
      fail: number;
      notEvaluable: number;
      notApplicable?: number;
    }>;
    authority: { primaryHosts?: string[]; nonEvidenceHosts?: string[]; primaryDocTypes?: string[]; materialDefault?: string } | null;
    knowledge: DomainKnowledgeEntry[];
    delivery: { obligations?: Array<{ id: string; title: string; section: string; owner: string; sourceRef: string; packageId: string; instruction: string; knowledgeRefs: string[] }>; sections: Array<{ key: string; title: string; required: boolean; bindRoles: string[]; bindFindings: string[]; gapSection: boolean }> };
    reads: Array<{ id: string; executionId: string; toolId: string; state: string; args: { id?: string; skillId?: string; extensionId?: string; offset?: number }; at: string }>;
    roleBindings: Record<string, { name?: string; description?: string; prompt?: string; promptDigest?: string; tools: string[]; knowledge: string[]; skills: string[]; skillDetails: Array<{ extensionId: string; name: string; content: string; digest: string }> }>;
    untouched: string[];
  };
  artifacts: Array<{
    id: string;
    kind: string;
    name: string;
    authority?: string;
    sourceUrl?: string;
    currentVersion: number;
    versions: Array<{ authority?: string; createdByExecutionId?: string; id: string; version: number; kind: string; name: string; digest: string; mime: string; size: number; createdAt: string; createdByRole: string | null; meta: any }>;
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
    verdicts: Array<{
      ruleId: string;
      verdict: string;
      severity: string;
      detail: string;
      reason?: string;
      businessMeaning: string;
      affects?: string[];
      sourceRef?: string;
    }>;
    claims: Array<{ metric: string; value: number; unit?: string; entity?: string; period?: string; scope?: string; evidenceId: string }>;
    citations: string[];
    evaluationId: string | null;
    evidence: Array<{ id: string; materialVersionId?: string; materialName: string; locator: any; quote: string; digest: string; authority: string; sourceUrl: string }>;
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
  readiness?: {
    state: 'MODEL_REQUIRED' | 'BUILDING' | 'READY';
    model: ScenarioReadiness['model'];
    canCreateBusinessTask: boolean;
  };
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


export interface ScenarioReadiness {
  state: 'MODEL_REQUIRED' | 'BUILDING' | 'READY';
  model: {
    state: 'NOT_CONFIGURED' | 'UNVERIFIED' | 'VERIFIED' | 'DEPLOYMENT';
    profile: string | null;
    provider?: string;
    name?: string;
    message?: string;
    verifiedAt?: string | null;
    error?: string | null;
    canCallModel?: boolean;
  };
  reasons: string[];
  canCreateBusinessTask: boolean;
}

export interface ScenarioWorkspaceState {
  workspace: {
    scenarioId: string;
    activeRevisionId: string | null;
    builderTaskId: string | null;
    createdAt: string;
    updatedAt: string;
  };
  readiness: ScenarioReadiness;
  current: null | {
    revisionId: string;
    scenarioId: string;
    digest: string;
    effectiveDigest: string;
    createdAt: string;
    business: { name: string; goal: string; scope: string; outOfScope: string; deliverables: string };
    roles: Array<{
      id: string;
      name: string;
      description: string;
      whenToUse: string;
      enabled: boolean;
      isMain: boolean;
      tools: string[];
      skills: Array<{ extensionId: string; name: string; status: string; digest: string }> | string[];
      modelProfile: string | null;
    }>;
    deliverySections: Array<{ key: string; title: string; requirement: string }>;
    knowledgeCount: number;
    gaps: string[];
  };
  draft: null | {
    id: string;
    seq: number;
    status: string;
    base_revision_id: string | null;
    validation: string;
    updated_at: string;
  };
  preview: null | ScenarioPreview;
  messages: Array<{ id: string; sender: string; role: string; content: string; thinking?: string | null; createdAt: string }>;
  requests: Array<{
    id: string;
    executionId: string;
    kind: 'question' | 'approval';
    status: string;
    title: string;
    body: string;
    options: string[];
    answer: null | { value?: string; decision?: string; note?: string };
    createdAt: string;
    answeredAt: string | null;
  }>;
  building: boolean;
  stalled: boolean;
  sources: Array<{
    id: string;
    name: string;
    versionId: string;
    state: string;
    chars: number;
    error: string | null;
    excluded: boolean;
    createdAt: string;
  }>;
  extensions: Array<{
    id: string;
    kind: 'skill' | 'plugin';
    name: string;
    description: string;
    status: string;
    digest: string;
    manifest: any;
  }>;
  connections: Array<{
    id: string;
    name: string;
    pluginId: string;
    connectionType: string;
    verifyState: string;
    verifyError: string | null;
    revokedAt?: string | null;
    config: any;
  }>;
}

export interface ScenarioPreview {
  draftId: string;
  draftSeq: number;
  baseRevisionId: string | null;
  previewDigest: string;
  status: string;
  applicable: boolean;
  validation: { ok: boolean; errorCount: number; warningCount: number; issues: Array<{ pointer: string; code: string; message: string; severity: string }> };
  gaps: string[];
  groups: Array<{
    key: string;
    title: string;
    items?: Array<{ label: string; value: string; source?: string }>;
    roles?: Array<{
      id: string;
      name: string;
      description: string;
      whenToUse: string;
      enabled: boolean;
      isMain: boolean;
      prompt: string;
      promptDigest: string;
      tools: string[];
      requestedTools: string[];
      skills: Array<{ id: string; name: string; status: string; digest: string; chars: number }>;
      model: null | { profileId: string; provider: string; name: string };
    }>;
    knowledge?: Array<{ id: string; title: string; status: string; sourceVersionIds: string[]; chars: number }>;
    tools?: Array<{ roleId: string; tools: string[]; requested: string[] }>;
    plugins?: Array<{ pluginId: string; operationId: string; status: string; detail: string }>;
    warnings?: string[];
    template?: string;
    summary?: string;
    sections?: Array<{ key: string; title: string; requirement: string }>;
    evidenceRequired?: boolean;
    checkpoints?: Array<{ id: string; title: string; question: string; options: string[]; required: boolean }>;
  }>;
}


export interface DomainKnowledgeEntry {
  id: string;
  title: string;
  kind: string;
  authority: string;
  status: string;
  roles: string[];
  asOf?: string;
  sourceRef?: string;
  sourceVersionIds?: string[];
  packageId?: string;
  chars: number;
  text: string;
}

export interface DomainRule {
  id: string;
  category: string;
  check: string;
  authority: string;
  status: string;
  severity: string;
  effectiveSeverity: string;
  required: boolean;
  metric?: string;
  op?: string;
  value?: number;
  expr?: string;
  assert?: string;
  unit?: string;
  businessMeaning?: string;
  affects?: string[];
  sourceRef?: string;
  packageId?: string;
}

export interface DomainView {
  revisionId: string;
  scenarioId: string;
  packages: Array<{ id: string; version: string; digest: string; layers: string[] }>;
  counts: {
    knowledge: number;
    rules: number;
    requiredSections: number;
    pendingConfirmations: number;
    blockingRules: number;
    skills: number;
  };
  authority: {
    primaryHosts: string[];
    nonEvidenceHosts: string[];
    primaryDocTypes: string[];
    materialDefault: string;
  };
  knowledge: DomainKnowledgeEntry[];
  rules: DomainRule[];
  skills: Array<{
    id: string;
    name: string;
    description: string;
    digest: string;
    chars: number;
    text: string;
    roles: string[];
  }>;
  sections: Array<{ key: string; title: string; required: boolean; gapSection: boolean; bindFindings: string[] }>;
}

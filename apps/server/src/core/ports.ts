import type { AuditActor, AuditEventType } from '@af/contracts';

export interface LaunchSpec {
  executionId: string;
  taskId: string;
  role: string;
  command: string;
  args: string[];
  cwd: string;
  /** container workdir when the backend runs in a container */
  containerCwd?: string;
  env: Record<string, string>;
  mounts: Array<{ source: string; target: string; readOnly: boolean }>;
  containerName: string;
  /** backend-specific image, ignored by the local runner */
  image?: string;
  network?: string;
}

export interface PiRecord {
  type?: string;
  id?: string;
  command?: string;
  success?: boolean;
  error?: string;
  data?: any;
  [key: string]: any;
}

export interface RuntimeHandleState {
  alive: boolean;
  runState: string;
}

export interface RuntimePort {
  handleState(executionId: string): RuntimeHandleState;
  prompt(executionId: string, text: string): Promise<void>;
  steer(executionId: string, text: string): Promise<void>;
  abort(executionId: string, reason: string): Promise<void>;
  respondDialog(
    executionId: string,
    piDialogId: string,
    response: { value?: string; confirmed?: boolean; cancelled?: boolean },
  ): Promise<boolean>;
  startExecution(executionId: string, initialPrompt?: string): Promise<void>;
  releaseExecution(executionId: string, reason: string): Promise<void>;
}

export interface DialogRequest {
  id: string;
  method: 'select' | 'input' | 'editor' | 'confirm' | string;
  title?: string;
  message?: string;
  options?: string[];
  prefill?: string;
  placeholder?: string;
}

export interface RuntimeHost {
  /** Resolve everything the process needs to boot (system prompt, args, env). */
  buildLaunch(executionId: string): Promise<LaunchSpec>;
  /** An assistant message completed (authoritative message). */
  onAssistantMessage(executionId: string, message: any): Promise<void>;
  /** Token deltas for live display only. */
  onAssistantDelta(executionId: string, messageId: string, delta: string): void;
  /** Pi reached a settled state (no automatic follow-up work). */
  onSettled(executionId: string, aborted: boolean): Promise<void>;
  /** Pi is actively working on a turn. */
  onRunStart(executionId: string): Promise<void>;
  onStalled?(executionId: string): Promise<void>;
  /** A dialog request emitted by the AF extension. */
  onDialogRequest(executionId: string, request: DialogRequest): Promise<void>;
  /** Native runtime tool events, used for cross-checking and transparency. */
  onRuntimeToolEvent(
    executionId: string,
    event: { phase: 'start' | 'end'; toolName: string; toolCallId: string; isError?: boolean },
  ): Promise<void>;
  onUsage(executionId: string, usage: { input: number; output: number; cost: number }, callId: string): Promise<void>;
  onProcessExit(executionId: string, info: { code: number | null; signal: string | null; intentional: boolean; stderrTail: string }): Promise<void>;
  audit(executionId: string, type: AuditEventType, actor: AuditActor, payload: Record<string, unknown>): Promise<void>;
}

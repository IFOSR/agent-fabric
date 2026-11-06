import type { ExecutionStage, StageOwner } from '@af/contracts';

export interface ExecutionStageInput {
  role: string;
  status: string;
  runState: string;
  cleanupState: string;
  updatedAt: string;
  pendingResultId: string | null;
  /** Timestamp of the oldest pending human request bound to this execution. */
  pendingRequestAt?: string | null;
  /** False when a newer execution owns the plan node (history only). */
  isCurrent?: boolean;
}

export interface ExecutionStageView {
  stage: ExecutionStage;
  owner: StageOwner;
  stageSince: string;
}

const TERMINAL_MAIN_STATUSES = new Set(['FAILED', 'UNKNOWN', 'STOPPED']);

/**
 * The single source of truth for the user-facing stage of a child execution.
 *
 * Raw status fields stay in the database, but the UI must never stitch them
 * together itself: ACTIVE + IDLE is "stalled", not "online and waiting".
 */
export function deriveChildStage(input: ExecutionStageInput): ExecutionStageView {
  const { status, runState, cleanupState, updatedAt, pendingResultId } = input;

  if (status === 'REWORK') return { stage: 'REWORKED', owner: 'none', stageSince: updatedAt };
  if (status === 'ACCEPTED') return { stage: 'COMPLETED', owner: 'none', stageSince: updatedAt };
  if (input.isCurrent === false) {
    return { stage: 'SUPERSEDED', owner: 'none', stageSince: updatedAt };
  }
  if (status === 'BLOCKED') return { stage: 'BLOCKED', owner: 'none', stageSince: updatedAt };
  if (input.pendingRequestAt) {
    return { stage: 'WAITING_USER', owner: 'user', stageSince: input.pendingRequestAt };
  }
  if (status === 'QUEUED' || status === 'CREATED' || status === 'STARTING') {
    return { stage: 'QUEUED', owner: 'af', stageSince: updatedAt };
  }
  if (status === 'ACTIVE') {
    if (runState === 'RUNNING') return { stage: 'RUNNING', owner: 'agent', stageSince: updatedAt };
    if (runState === 'WAITING_USER' || runState === 'WAITING_APPROVAL') {
      return { stage: 'WAITING_USER', owner: 'user', stageSince: updatedAt };
    }
    if (pendingResultId) return { stage: 'AWAITING_REVIEW', owner: 'main', stageSince: updatedAt };
    if (cleanupState === 'RELEASED') return { stage: 'FAILED', owner: 'main', stageSince: updatedAt };
    return { stage: 'STALLED', owner: 'af', stageSince: updatedAt };
  }
  if (status === 'SUBMITTED') {
    if (pendingResultId) return { stage: 'AWAITING_REVIEW', owner: 'main', stageSince: updatedAt };
    return { stage: 'COMPLETED', owner: 'none', stageSince: updatedAt };
  }
  if (TERMINAL_MAIN_STATUSES.has(status)) return { stage: 'FAILED', owner: 'main', stageSince: updatedAt };
  return { stage: 'NOT_STARTED', owner: 'af', stageSince: updatedAt };
}

/**
 * Main executions have their own stage set. "Online standby" is only valid
 * when there is genuinely no internal work waiting for the main agent.
 */
export function deriveMainStage(
  input: ExecutionStageInput & {
    taskActive: boolean;
    pendingWork: boolean;
    pendingWorkSince?: string | null;
  },
): ExecutionStageView {
  const { status, runState, cleanupState, updatedAt, taskActive } = input;
  if (input.isCurrent === false) {
    return { stage: 'SUPERSEDED', owner: 'none', stageSince: updatedAt };
  }
  if (status === 'BLOCKED') return { stage: 'BLOCKED', owner: 'none', stageSince: updatedAt };
  const unavailable = cleanupState === 'RELEASED' || TERMINAL_MAIN_STATUSES.has(status);
  if (unavailable && taskActive) {
    return { stage: 'MAIN_UNAVAILABLE', owner: 'af', stageSince: updatedAt };
  }
  if (input.pendingRequestAt) {
    return { stage: 'WAITING_USER', owner: 'user', stageSince: input.pendingRequestAt };
  }
  if (runState === 'RUNNING') return { stage: 'MAIN_BUSY', owner: 'agent', stageSince: updatedAt };
  if (runState === 'WAITING_USER' || runState === 'WAITING_APPROVAL') {
    return { stage: 'WAITING_USER', owner: 'user', stageSince: updatedAt };
  }
  if (input.pendingWork) {
    // Waiting time starts when the main agent last became idle, or when the
    // pending work arrived afterwards. Never inherit the age of an old plan
    // node that the main just finished working on.
    const since =
      input.pendingWorkSince && input.pendingWorkSince > updatedAt ? input.pendingWorkSince : updatedAt;
    return { stage: 'MAIN_PENDING', owner: 'main', stageSince: since };
  }
  return { stage: 'MAIN_IDLE', owner: 'user', stageSince: updatedAt };
}

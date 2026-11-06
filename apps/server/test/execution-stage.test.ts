import { describe, expect, it } from 'vitest';
import { deriveChildStage, deriveMainStage } from '../src/core/execution-stage';

const base = {
  role: 'risk-analyst',
  status: 'ACTIVE',
  runState: 'IDLE',
  cleanupState: 'PRESENT',
  updatedAt: '2026-01-01T00:00:00.000Z',
  pendingResultId: null,
  pendingRequestAt: null,
};

describe('deriveChildStage', () => {
  it('treats a settled child without a result as stalled, never as standby', () => {
    expect(deriveChildStage(base)).toEqual({
      stage: 'STALLED',
      owner: 'af',
      stageSince: base.updatedAt,
    });
  });

  it('keeps a pending human request as the user-owned stage', () => {
    const stage = deriveChildStage({ ...base, pendingRequestAt: '2026-01-01T00:01:00.000Z' });
    expect(stage.stage).toBe('WAITING_USER');
    expect(stage.owner).toBe('user');
    expect(stage.stageSince).toBe('2026-01-01T00:01:00.000Z');
  });

  it('derives review ownership from a pending result', () => {
    const stage = deriveChildStage({ ...base, status: 'SUBMITTED', pendingResultId: 'res_1' });
    expect(stage).toMatchObject({ stage: 'AWAITING_REVIEW', owner: 'main' });
  });

  it('treats a released active execution without a result as failed', () => {
    const stage = deriveChildStage({ ...base, cleanupState: 'RELEASED' });
    expect(stage).toMatchObject({ stage: 'FAILED', owner: 'main' });
  });

  it('marks an execution superseded by a newer plan owner as history', () => {
    const stage = deriveChildStage({ ...base, status: 'FAILED', cleanupState: 'RELEASED', isCurrent: false });
    expect(stage).toMatchObject({ stage: 'SUPERSEDED', owner: 'none' });
  });

  it('keeps running and completed states distinct', () => {
    expect(deriveChildStage({ ...base, runState: 'RUNNING' })).toMatchObject({ stage: 'RUNNING', owner: 'agent' });
    expect(deriveChildStage({ ...base, status: 'ACCEPTED' })).toMatchObject({ stage: 'COMPLETED', owner: 'none' });
  });
});

describe('deriveMainStage', () => {
  const mainBase = { ...base, role: 'main' };

  it('is idle only when there is no pending internal work', () => {
    expect(
      deriveMainStage({ ...mainBase, taskActive: true, pendingWork: false }),
    ).toMatchObject({ stage: 'MAIN_IDLE', owner: 'user' });
  });

  it('reports pending work instead of standby', () => {
    const stage = deriveMainStage({
      ...mainBase,
      taskActive: true,
      pendingWork: true,
      pendingWorkSince: '2026-01-01T00:02:00.000Z',
    });
    expect(stage).toMatchObject({ stage: 'MAIN_PENDING', owner: 'main' });
    expect(stage.stageSince).toBe('2026-01-01T00:02:00.000Z');
  });

  it('does not inherit the age of an old plan node for the current wait cycle', () => {
    const stage = deriveMainStage({
      ...mainBase,
      updatedAt: '2026-01-01T01:00:00.000Z',
      taskActive: true,
      pendingWork: true,
      pendingWorkSince: '2026-01-01T00:00:00.000Z',
    });
    expect(stage.stageSince).toBe('2026-01-01T01:00:00.000Z');
  });

  it('treats an unavailable main as an AF-owned recovery stage while the task is active', () => {
    const stage = deriveMainStage({
      ...mainBase,
      status: 'FAILED',
      cleanupState: 'RELEASED',
      taskActive: true,
      pendingWork: true,
    });
    expect(stage).toMatchObject({ stage: 'MAIN_UNAVAILABLE', owner: 'af' });
  });

  it('does not claim an unavailable main on a finished task', () => {
    const stage = deriveMainStage({
      ...mainBase,
      status: 'FAILED',
      cleanupState: 'RELEASED',
      taskActive: false,
      pendingWork: false,
    });
    expect(stage).toMatchObject({ stage: 'MAIN_IDLE', owner: 'user' });
  });
});

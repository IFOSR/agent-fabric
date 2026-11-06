import { spawn, type ChildProcessWithoutNullStreams } from 'node:child_process';
import { StringDecoder } from 'node:string_decoder';
import { newId, nowIso } from '../util/ids';
import type { LaunchSpec, PiRecord, RuntimeHandleState, RuntimeHost, RuntimePort } from '../core/ports';
import { AfError } from '../util/errors';
import { log } from '../util/log';

const MAX_RECORD_BYTES = 8 * 1024 * 1024;
const STDERR_TAIL_BYTES = 16 * 1024;

export interface RuntimeBackend {
  spawn(spec: LaunchSpec): ChildProcessWithoutNullStreams;
  stop(spec: LaunchSpec): Promise<void>;
}

export class LocalRuntimeBackend implements RuntimeBackend {
  spawn(spec: LaunchSpec): ChildProcessWithoutNullStreams {
    return spawn(spec.command, spec.args, {
      cwd: spec.cwd,
      env: { ...process.env, ...spec.env },
      stdio: ['pipe', 'pipe', 'pipe'],
    });
  }

  async stop(spec: LaunchSpec): Promise<void> {
    // Local processes are killed through their ChildProcess handle.
    void spec;
  }
}

export class DockerRuntimeBackend implements RuntimeBackend {
  constructor(private readonly resources = { dockerMemory: '2g', dockerCpus: 2, dockerTmpfsMiB: 256 }) {}
  spawn(spec: LaunchSpec): ChildProcessWithoutNullStreams {
    const args: string[] = ['run', '--rm', '-i', '--name', spec.containerName, '--add-host', 'host.docker.internal:host-gateway'];
    if (spec.network) args.push('--network', spec.network);
    args.push('--read-only', '--tmpfs', `/tmp:rw,size=${this.resources.dockerTmpfsMiB}m`, '--tmpfs', `/home/af:rw,size=${this.resources.dockerTmpfsMiB}m`, '--security-opt', 'no-new-privileges');
    args.push('--memory', this.resources.dockerMemory, '--cpus', String(this.resources.dockerCpus), '--pids-limit', '256', '--user', process.env.AF_WORKER_USER ?? '1000:1000');
    for (const mount of spec.mounts) {
      args.push('-v', `${mount.source}:${mount.target}${mount.readOnly ? ':ro' : ''}`);
    }
    args.push('-w', spec.containerCwd ?? spec.cwd);
    for (const [key, value] of Object.entries(spec.env)) args.push('-e', `${key}=${value}`);
    if (!spec.image) throw new AfError('INTERNAL', 'docker runtime requires an image');
    args.push(spec.image, spec.command, ...spec.args);
    return spawn(process.env.AF_DOCKER_BIN ?? 'docker', args, { stdio: ['pipe', 'pipe', 'pipe'] });
  }

  async stop(spec: LaunchSpec): Promise<void> {
    await new Promise<void>((resolve) => {
      const child = spawn(process.env.AF_DOCKER_BIN ?? 'docker', ['kill', spec.containerName], { stdio: 'ignore' });
      child.on('exit', () => resolve());
      child.on('error', () => resolve());
    });
  }
}

interface PendingRequest {
  resolve: (value: PiRecord) => void;
  reject: (error: unknown) => void;
  timer: NodeJS.Timeout;
  label: string;
}

interface Handle {
  executionId: string;
  spec: LaunchSpec;
  child: ChildProcessWithoutNullStreams;
  backend: RuntimeBackend;
  pending: Map<string, PendingRequest>;
  stderrTail: string;
  intentionalStop: boolean;
  exited: boolean;
  runState: 'IDLE' | 'RUNNING';
  currentMessageId: string | null;
  exitPromise: Promise<void>;
  deadlineTimer?: NodeJS.Timeout;
  lastActivityAt: number;
  dialogs: Set<string>;
}

export interface PiRuntimeOptions {
  host: RuntimeHost;
  backend: RuntimeBackend;
  startupTimeoutMs: number;
  stopGraceMs: number;
  inactivityTimeoutSeconds: number;
}

/**
 * Owns Pi processes. It only understands the JSONL RPC transport and process
 * lifecycle; all business meaning is delegated to the RuntimeHost.
 */
export class PiRuntimeManager implements RuntimePort {
  private readonly cancelledStarts = new Set<string>();
  private readonly starting = new Set<string>();
  private readonly handles = new Map<string, Handle>();

  constructor(private readonly opts: PiRuntimeOptions) {}

  handleState(executionId: string): RuntimeHandleState {
    const handle = this.handles.get(executionId);
    if (!handle || handle.exited) return { alive: false, runState: 'IDLE' };
    return { alive: true, runState: handle.runState };
  }

  isAlive(executionId: string): boolean {
    return this.handleState(executionId).alive;
  }

  async startExecution(executionId: string, initialPrompt?: string): Promise<void> {
    if (this.handles.has(executionId)) return;
    if (this.cancelledStarts.has(executionId)) return;
    this.starting.add(executionId);
    let spec: LaunchSpec;
    try { spec = await this.opts.host.buildLaunch(executionId); }
    finally { this.starting.delete(executionId); }
    if (this.cancelledStarts.has(executionId)) return;
    const child = this.opts.backend.spawn(spec);
    const handle: Handle = {
      executionId,
      spec,
      child,
      backend: this.opts.backend,
      pending: new Map(),
      stderrTail: '',
      intentionalStop: false,
      exited: false,
      runState: 'IDLE',
      currentMessageId: null,
      lastActivityAt: Date.now(),
      dialogs: new Set(),
      exitPromise: Promise.resolve(),
    };
    this.handles.set(executionId, handle);

    let resolveExit: () => void = () => undefined;
    handle.exitPromise = new Promise<void>((resolve) => {
      resolveExit = resolve;
    });

    const decoder = new StringDecoder('utf8');
    let buffer = '';
    child.stdout.on('data', (chunk: Buffer) => {
      buffer += decoder.write(chunk);
      while (true) {
        const idx = buffer.indexOf('\n');
        if (idx === -1) break;
        let line = buffer.slice(0, idx);
        buffer = buffer.slice(idx + 1);
        if (line.endsWith('\r')) line = line.slice(0, -1);
        if (!line.trim()) continue;
        if (line.length > MAX_RECORD_BYTES) {
          void this.opts.host.audit(executionId, 'integrity.violation', { type: 'runtime', id: 'pi-runtime' }, {
            reason: 'oversized RPC record',
            bytes: line.length,
          });
          continue;
        }
        let record: PiRecord;
        try {
          record = JSON.parse(line);
        } catch {
          void this.opts.host.audit(executionId, 'integrity.violation', { type: 'runtime', id: 'pi-runtime' }, {
            reason: 'unparseable RPC record',
            sample: line.slice(0, 200),
          });
          continue;
        }
        this.dispatchRecord(handle, record);
      }
    });
    child.stderr.on('data', (chunk: Buffer) => {
      const text = decoder.write(chunk);
      handle.stderrTail = (handle.stderrTail + text).slice(-STDERR_TAIL_BYTES);
      for (const line of text.split(/\r?\n/)) {
        if (line.trim()) log.debug('pi.stderr', { executionId, line: line.slice(0, 500) });
      }
    });
    child.on('error', (err) => {
      void this.opts.host.audit(executionId, 'execution.failed', { type: 'runtime', id: 'pi-runtime' }, {
        reason: 'process spawn failed',
        error: err.message,
      });
    });
    child.on('exit', (code, signal) => {
      handle.exited = true;
      for (const [, pending] of handle.pending) {
        clearTimeout(pending.timer);
        pending.reject(new AfError('STATE_CONFLICT', `Pi process exited while waiting for ${pending.label}`));
      }
      handle.pending.clear();
      if (handle.deadlineTimer) clearTimeout(handle.deadlineTimer);
      resolveExit();
      void this.opts.host.onProcessExit(executionId, {
        code,
        signal,
        intentional: handle.intentionalStop,
        stderrTail: handle.stderrTail,
      });
      this.handles.delete(executionId);
    });

    // Ask for the Pi session id so AF can map its own session id to Pi's.
    try {
      const state = await this.request(executionId, { type: 'get_state' }, 5000);
      const sessionId = state?.data?.sessionId;
      if (typeof sessionId === 'string') await this.opts.host.audit(executionId, 'execution.started', { type: 'runtime', id: 'pi-runtime' }, { piSessionId: sessionId });
    } catch {
      /* get_state is optional for recorded runtimes */
    }

    if (handle.deadlineTimer) clearTimeout(handle.deadlineTimer);
    handle.deadlineTimer = setInterval(() => {
      if (handle.runState === 'RUNNING' && handle.dialogs.size === 0 && Date.now() - handle.lastActivityAt >= this.opts.inactivityTimeoutSeconds * 1000) {
        handle.lastActivityAt = Date.now();
        void this.onDeadline(executionId).catch((err) => log.error('pi.stall.failed', { executionId, error: String(err) }));
      }
    }, Math.min(30_000, this.opts.inactivityTimeoutSeconds * 1000));
    handle.deadlineTimer.unref?.();

    if (initialPrompt) await this.prompt(executionId, initialPrompt);
  }

  private async onDeadline(executionId: string): Promise<void> {
    const handle = this.handles.get(executionId);
    if (!handle) return;
    await this.opts.host.audit(executionId, 'execution.failed', { type: 'af', id: 'af-core' }, {
      reason: 'execution stalled without progress',
    });
    await this.abort(executionId, 'execution stalled without progress');
    handle.runState = 'IDLE';
    await this.opts.host.onStalled?.(executionId);
  }

  private dispatchRecord(handle: Handle, record: PiRecord): void {
    if (record.type === 'response') {
      if (record.id) {
        const pending = handle.pending.get(record.id);
        if (pending) {
          handle.pending.delete(record.id);
          clearTimeout(pending.timer);
          if (record.success === false) pending.reject(new Error(record.error ?? 'Pi command failed'));
          else pending.resolve(record);
        }
      }
      return;
    }
    handle.lastActivityAt = Date.now();
    if (record.type === 'extension_ui_request') {
      const method = String(record.method ?? '');
      if (['select', 'input', 'editor', 'confirm'].includes(method)) {
        handle.dialogs.add(String(record.id));
        void this.opts.host.onDialogRequest(handle.executionId, {
          id: String(record.id),
          method: method as any,
          title: record.title,
          message: record.message,
          options: record.options,
          prefill: record.prefill,
          placeholder: record.placeholder,
        });
      }
      return;
    }
    if (record.type === 'message_start') {
      const id = record.message?.id ?? record.messageId;
      handle.currentMessageId = typeof id === 'string' ? id : newId('turn');
      return;
    }
    if (record.type === 'message_update') {
      const delta = record.assistantMessageEvent;
      if (delta?.type === 'text_delta' && typeof delta.delta === 'string') {
        if (!handle.currentMessageId) handle.currentMessageId = newId('turn');
        this.opts.host.onAssistantDelta(handle.executionId, handle.currentMessageId, delta.delta);
      }
      if (record.usage) void this.reportUsage(handle, record.usage);
      return;
    }
    if (record.type === 'message_end') {
      if (record.message) void this.opts.host.onAssistantMessage(handle.executionId, record.message);
      if (record.usage) void this.reportUsage(handle, record.usage);
      return;
    }
    if (record.type === 'agent_start' || record.type === 'turn_start') {
      handle.runState = 'RUNNING';
      void this.opts.host.onRunStart(handle.executionId);
      return;
    }
    if (record.type === 'agent_settled') {
      handle.runState = 'IDLE';
      handle.currentMessageId = null;
      void this.opts.host.onSettled(handle.executionId, Boolean(record.aborted));
      return;
    }
    if (record.type === 'tool_execution_start' || record.type === 'tool_execution_end') {
      void this.opts.host.onRuntimeToolEvent(handle.executionId, {
        phase: record.type === 'tool_execution_start' ? 'start' : 'end',
        toolName: String(record.toolName ?? ''),
        toolCallId: String(record.toolCallId ?? ''),
        isError: record.isError,
      });
      return;
    }
    if (record.type === 'compaction_start') {
      handle.runState = 'RUNNING';
      return;
    }
  }

  private async reportUsage(handle: Handle, usage: any): Promise<void> {
    const input = Number(usage?.input ?? usage?.inputTokens ?? 0);
    const output = Number(usage?.output ?? usage?.outputTokens ?? 0);
    const cost = Number(usage?.cost?.total ?? usage?.cost ?? 0);
    if (!input && !output) return;
    const callId = handle.currentMessageId ?? `${handle.executionId}:usage`;
    await this.opts.host.onUsage(handle.executionId, { input, output, cost }, callId);
  }

  private async request(executionId: string, command: Record<string, unknown>, timeoutMs = 30_000): Promise<PiRecord> {
    const handle = this.handles.get(executionId);
    if (!handle) throw new AfError('STATE_CONFLICT', `no live Pi process for execution ${executionId}`);
    if (handle.exited) throw new AfError('STATE_CONFLICT', 'Pi process has exited');
    const id = (command.id as string) ?? newId('cmd');
    const payload = { ...command, id };
    return new Promise<PiRecord>((resolve, reject) => {
      const timer = setTimeout(() => {
        handle.pending.delete(id);
        reject(new AfError('STATE_CONFLICT', `Pi command ${String(command.type)} timed out`));
      }, timeoutMs);
      timer.unref?.();
      handle.pending.set(id, { resolve, reject, timer, label: String(command.type) });
      try {
        handle.child.stdin.write(`${JSON.stringify(payload)}\n`, (err) => {
          if (err) {
            handle.pending.delete(id);
            clearTimeout(timer);
            reject(err);
          }
        });
      } catch (err) {
        handle.pending.delete(id);
        clearTimeout(timer);
        reject(err);
      }
    });
  }

  async prompt(executionId: string, text: string): Promise<void> {
    const handle = this.handles.get(executionId);
    if (!handle || handle.exited) throw new AfError('STATE_CONFLICT', `execution ${executionId} is not running`);
    handle.runState = 'RUNNING';
    handle.lastActivityAt = Date.now();
    try {
      await this.request(executionId, { type: 'prompt', message: text }, this.opts.startupTimeoutMs);
    } catch (err) {
      // Pi rejects a second prompt while a run is active. The delivery is still
      // valid; queue it as a follow-up instead of losing or duplicating it.
      if (/already processing|streamingBehavior/i.test((err as Error).message)) {
        await this.request(executionId, { type: 'follow_up', message: text }, this.opts.startupTimeoutMs);
        return;
      }
      throw err;
    }
  }

  async steer(executionId: string, text: string): Promise<void> {
    const handle = this.handles.get(executionId);
    if (!handle || handle.exited) throw new AfError('STATE_CONFLICT', `execution ${executionId} is not running`);
    await this.request(executionId, { type: 'steer', message: text }, this.opts.startupTimeoutMs);
  }

  async respondDialog(
    executionId: string,
    piDialogId: string,
    response: { value?: string; confirmed?: boolean; cancelled?: boolean },
  ): Promise<boolean> {
    const handle = this.handles.get(executionId);
    if (!handle || handle.exited) return false;
    handle.dialogs.delete(piDialogId);
    handle.lastActivityAt = Date.now();
    const record: Record<string, unknown> = { type: 'extension_ui_response', id: piDialogId };
    if (response.cancelled) record.cancelled = true;
    else if (response.confirmed !== undefined) record.confirmed = response.confirmed;
    else record.value = response.value ?? '';
    handle.child.stdin.write(`${JSON.stringify(record)}\n`);
    return true;
  }

  async abort(executionId: string, reason: string): Promise<void> {
    const handle = this.handles.get(executionId);
    if (!handle || handle.exited) return;
    log.info('pi.runtime.abort', { executionId, reason });
    try {
      await this.request(executionId, { type: 'abort' }, 5000);
    } catch {
      /* abort may race with process exit */
    }
  }

  async releaseExecution(executionId: string, reason: string): Promise<void> {
    this.cancelledStarts.add(executionId);
    const handle = this.handles.get(executionId);
    if (!handle) return;
    handle.intentionalStop = true;
    log.info('pi.runtime.release', { executionId, reason });
    try {
      await this.request(executionId, { type: 'abort' }, 3000);
    } catch {
      /* ignore */
    }
    try {
      handle.child.stdin.end();
    } catch {
      /* ignore */
    }
    const killTimer = setTimeout(() => {
      if (!handle.exited) {
        try {
          handle.child.kill('SIGTERM');
        } catch {
          /* ignore */
        }
      }
    }, 300);
    killTimer.unref?.();
    const forceTimer = setTimeout(() => {
      if (!handle.exited) {
        try {
          handle.child.kill('SIGKILL');
        } catch {
          /* ignore */
        }
        void handle.backend.stop(handle.spec);
      }
    }, this.opts.stopGraceMs);
    forceTimer.unref?.();
    await Promise.race([handle.exitPromise, new Promise((resolve) => setTimeout(resolve, this.opts.stopGraceMs + 1000))]);
    clearTimeout(killTimer);
    clearTimeout(forceTimer);
  }

  async releaseAll(): Promise<void> {
    await Promise.all(Array.from(new Set([...this.handles.keys(), ...this.starting])).map((id) => this.releaseExecution(id, 'shutdown')));
  }

  lastStderr(executionId: string): string {
    return this.handles.get(executionId)?.stderrTail ?? '';
  }

  markCleanup(executionId: string): void {
    const handle = this.handles.get(executionId);
    if (handle) handle.intentionalStop = true;
  }

  startedAt(): string {
    return nowIso();
  }
}

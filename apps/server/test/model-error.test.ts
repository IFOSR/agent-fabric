import { afterEach, describe, expect, it } from 'vitest';
import { startTestServer, type TestServer } from './helpers';

let server: TestServer | undefined;

afterEach(async () => {
  await server?.close();
  server = undefined;
});

describe('model/provider errors', () => {
  it('pauses the task, records the reason, and stops the reminder loop', async () => {
    server = await startTestServer();
    const client = server.client('user_manager');
    await client.login();
    const created = await client.createTask('模型错误测试');
    const taskId = created.task.id;
    const main = server.services.coordinator.latestMainExecution(taskId)!;
    await server.services.coordinator.commitPlan(main, {
      nodes: [{ nodeId: 'main-work', title: '主 Agent 负责的收尾工作', assignee: 'main', deps: [] }],
    });

    await server.services.coordinator.onAssistantMessage(main.id, {
      role: 'assistant',
      stopReason: 'error',
      errorMessage: '403: insufficient_user_quota (remaining $0.003, required $1.94)',
      provider: 'code-cli',
      model: 'gpt-6-astra',
    });

    const execution = server.services.db.read((db) =>
      db.prepare('SELECT status, run_state FROM executions WHERE id=?').get(main.id),
    ) as { status: string; run_state: string };
    expect(execution.status).toBe('BLOCKED');
    expect(execution.run_state).toBe('IDLE');

    const task = server.services.db.read((db) => db.prepare('SELECT status FROM tasks WHERE id=?').get(taskId)) as {
      status: string;
    };
    expect(task.status).toBe('NEEDS_ATTENTION');

    const systemMessage = server.services.db.read((db) =>
      db
        .prepare("SELECT content FROM messages WHERE task_id=? AND sender='system' ORDER BY created_at DESC LIMIT 1")
        .get(taskId),
    ) as { content: string } | undefined;
    expect(systemMessage?.content).toContain('模型调用失败');
    expect(systemMessage?.content).toContain('insufficient_user_quota');

    const before = (
      server.services.db.read((db) =>
        db.prepare("SELECT COUNT(*) AS n FROM executions WHERE task_id=? AND role='main'").get(taskId),
      ) as { n: number }
    ).n;
    await server.services.coordinator.sweepLifecycle();
    const after = (
      server.services.db.read((db) =>
        db.prepare("SELECT COUNT(*) AS n FROM executions WHERE task_id=? AND role='main'").get(taskId),
      ) as { n: number }
    ).n;
    expect(after).toBe(before);

    await server.services.coordinator.addUserMessage(
      { id: 'user_manager', name: '客户经理', permissions: ['operate'] },
      taskId,
      '额度已恢复，请继续。',
    );
    const recovered = server.services.coordinator.latestMainExecution(taskId)!;
    expect(recovered.id).not.toBe(main.id);
    expect(recovered.status).not.toBe('BLOCKED');
  });

  it('does not treat a restart/abort as a model provider error', async () => {
    server = await startTestServer();
    const client = server.client('user_manager');
    await client.login();
    const created = await client.createTask('中止测试');
    const taskId = created.task.id;
    const main = server.services.coordinator.latestMainExecution(taskId)!;

    await server.services.coordinator.onAssistantMessage(main.id, {
      role: 'assistant',
      stopReason: 'aborted',
      errorMessage: 'Request was aborted',
      provider: 'deepseek',
      model: 'deepseek-flash',
    });

    const execution = server.services.db.read((db) =>
      db.prepare('SELECT status FROM executions WHERE id=?').get(main.id),
    ) as { status: string };
    expect(execution.status).not.toBe('BLOCKED');
    const task = server.services.db.read((db) => db.prepare('SELECT status FROM tasks WHERE id=?').get(taskId)) as {
      status: string;
    };
    expect(task.status).not.toBe('NEEDS_ATTENTION');
  });
});

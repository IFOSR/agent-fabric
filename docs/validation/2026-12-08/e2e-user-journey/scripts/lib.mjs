// Shared helpers for the user-journey E2E cases (2026-12-08).
// The browser is driven exactly like a business user: login screen, sidebar,
// task dialog, composer, tabs. Assertions use the visible UI first and the
// read-only API second (same evidence the UI shows).
import { createRequire } from 'node:module';
import fs from 'node:fs';
import path from 'node:path';

const require = createRequire(import.meta.url);
const { chromium } = require(process.env.AF_PLAYWRIGHT_MODULE
  || '/Users/yuanjubian/program/metawork/apps/desktop/node_modules/playwright-core');

export const BASE = process.env.AF_BASE_URL || 'http://127.0.0.1:8901';
export const OUT = process.env.AF_OUT
  || new URL('..', import.meta.url).pathname;
export const SHOTS = path.join(OUT, 'screenshots');
export const ARTIFACTS = path.join(OUT, 'artifacts');
export const USER = process.env.AF_USER || 'e2e_qa_1208';
export const PASSWORD = process.env.AF_PASSWORD || 'e2e-pass-1208';

fs.mkdirSync(SHOTS, { recursive: true });
fs.mkdirSync(ARTIFACTS, { recursive: true });

export async function launch() {
  const browser = await chromium.launch({
    executablePath: process.env.AF_CHROME || '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
    headless: true,
  });
  const context = await browser.newContext({ viewport: { width: 1440, height: 1000 }, acceptDownloads: true });
  const page = await context.newPage();
  const errors = [];
  page.on('pageerror', (error) => errors.push(`pageerror: ${error.message}`));
  page.on('console', (message) => {
    if (message.type() === 'error' && !/favicon|401/.test(message.text())) errors.push(`console: ${message.text()}`);
  });
  return { browser, context, page, errors };
}

export async function login(page, username = USER, password = PASSWORD) {
  await page.goto(BASE + '/', { waitUntil: 'domcontentloaded' });
  await page.locator('.login-card, .sidebar-logout').first().waitFor({ timeout: 20000 });
  if (await page.locator('.sidebar-logout').count()) {
    await page.getByRole('button', { name: '退出登录' }).click();
    await page.locator('.login-card').waitFor({ timeout: 15000 });
  }
  if (await page.locator('.login').count()) {
    await page.getByRole('tab', { name: '登录', exact: true }).click();
    await page.getByLabel('用户名').fill(username);
    await page.locator('input[type=password]').fill(password);
    await page.getByRole('button', { name: '登录', exact: true }).click();
    await page.locator('.sidebar-logout').waitFor({ timeout: 15000 });
  }
}

export async function shot(page, name) {
  const file = path.join(SHOTS, `${name}.png`);
  await page.screenshot({ path: file, fullPage: true });
  return file;
}

export function save(name, value) {
  const file = path.join(ARTIFACTS, name);
  fs.writeFileSync(file, typeof value === 'string' ? value : JSON.stringify(value, null, 2));
  return file;
}

export async function api(page, pathname, init = {}) {
  const response = await page.request.fetch(BASE + pathname, {
    ...init,
    headers: { origin: BASE, ...(init.headers || {}) },
  });
  const text = await response.text();
  let json = null;
  try { json = JSON.parse(text); } catch { /* binary or markdown */ }
  return { status: response.status(), json, text };
}

export const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

export async function waitFor(fn, { timeout = 60000, interval = 1000, label = 'condition' } = {}) {
  const started = Date.now();
  let last;
  while (Date.now() - started < timeout) {
    last = await fn();
    if (last) return last;
    await sleep(interval);
  }
  throw new Error(`timeout waiting for ${label}`);
}

export function clip(value, max = 4000) {
  const text = typeof value === 'string' ? value : JSON.stringify(value, null, 2);
  return text.length > max ? `${text.slice(0, max)}\n…(${text.length - max} chars omitted)` : text;
}

export function summarizeTask(snap) {
  if (!snap) return null;
  const messages = snap.messages || [];
  const deliveries = messages.filter((m) => m.kind === 'delivery' || m.sender === 'system');
  return {
    id: snap.task?.id,
    title: snap.task?.title,
    status: snap.task?.status,
    updatedAt: snap.task?.updatedAt,
    scenario: snap.scenario && { id: snap.scenario.id, version: snap.scenario.version },
    plan: (snap.plan?.nodes || []).map((n) => ({ nodeId: n.nodeId, title: n.title, assignee: n.assignee, status: n.status })),
    executions: (snap.executions || []).map((e) => ({ id: e.id, role: e.role, stage: e.stage, status: e.status })),
    requests: (snap.requests || []).map((r) => ({ id: r.id, kind: r.kind, title: r.title, status: r.status })),
    messageCount: messages.length,
    userMessages: messages.filter((m) => m.sender === 'user').map((m) => ({ id: m.id, content: m.content, createdAt: m.createdAt })),
    assistantTail: messages.filter((m) => m.sender === 'assistant').slice(-3).map((m) => ({ id: m.id, role: m.role, content: m.content?.slice(0, 1200) })),
    deliveryMessages: deliveries.map((m) => ({ id: m.id, kind: m.kind, content: m.content?.slice(0, 600) })),
    completion: snap.completion,
    artifacts: (snap.artifacts || []).map((a) => ({ id: a.id, kind: a.kind, name: a.name, versions: (a.versions || []).length })),
  };
}

export function watchEvents(page) {
  const counter = { total: 0, types: {} };
  page.on('request', (request) => {
    if (request.url().includes('/events')) counter.streams = (counter.streams || 0) + 1;
  });
  return counter;
}

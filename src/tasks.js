import crypto from 'node:crypto';
import { SolveError } from './errors.js';

const TASK_TTL_MS = 10 * 60 * 1000;

export class TaskStore {
  constructor(logger) {
    this.tasks = new Map();
    this.logger = logger;
    const timer = setInterval(() => this.purgeExpired(), 60_000);
    if (typeof timer.unref === 'function') timer.unref();
  }

  purgeExpired() {
    const now = Date.now();
    for (const [id, task] of this.tasks) {
      if (now - task.created >= TASK_TTL_MS) this.tasks.delete(id);
    }
  }

  newTaskId() {
    return crypto.randomBytes(16).toString('hex');
  }

  submit(pool, job, owner) {
    this.purgeExpired();
    const taskId = this.newTaskId();
    const task = {
      owner: owner || '',
      state: 'processing',
      outcome: null,
      error: null,
      created: Date.now(),
    };
    this.tasks.set(taskId, task);

    const start = new Date();
    const startText = start.toTimeString().slice(0, 8);
    const sitekey = (job.sitekey && job.sitekey[0]) || '';
    const run = async () => {
      try {
        const outcome = await pool.solve(job);
        task.state = 'ready';
        task.outcome = outcome;
        const token = outcome.token || (outcome.tokens && outcome.tokens[0]) || outcome.cf_clearance || '';
        this.logger.info(`| DONE | ${job.url} | ${sitekey ? sitekey.slice(0, 8) : '-'} | ${outcome.elapsed_ms}ms | ${String(token).slice(0, 16)}`);
      } catch (err) {
        const solveErr = err instanceof SolveError ? err : new SolveError('internal', err?.message || String(err));
        const mapped = solveErr.toResultError();
        task.state = 'failed';
        task.error = mapped;
        this.logger.info(`| FAIL | ${job.url} | ${sitekey ? sitekey.slice(0, 8) : '-'} | ${mapped.code} | ${mapped.message}`);
      }
    };
    run();
    return taskId;
  }

  view(taskId, owner) {
    this.purgeExpired();
    const task = this.tasks.get(taskId);
    if (!task || task.owner !== (owner || '')) return { kind: 'not_found' };
    if (task.state === 'processing') return { kind: 'processing' };
    if (task.state === 'ready') return { kind: 'ready', outcome: task.outcome };
    return { kind: 'failed', error: task.error };
  }
}

// 异步任务层：把同步的 SolverPool::solve 包成「立即返回 taskId + 轮询 /result」。
//
// 文档要求的行为：
//   GET/POST /turnstile  -> 立即 {"errorId":0,"taskId":"..."}
//   GET/POST /cf_clearance、/recaptcha_v3、/recaptcha_enterprise_v3 同上
//   GET /result?id=...   -> {"status":"processing"} 或 {"errorId":0,"status":"ready","solution":{...}}
//   结果保留 10 分钟，按 API key 隔离（不同 key 看不到彼此的任务）。

use crate::solver::{SolveError, SolveJob, SolveOutcome, SolverPool};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

// 结果保留时长（文档：默认 10 分钟）
const TASK_TTL: Duration = Duration::from_secs(10 * 60);

#[derive(Clone)]
enum TaskState {
    Processing,
    Ready(Arc<SolveOutcome>),
    // (errorCode, message)
    Failed(String, String),
}

struct Task {
    // 归属的 API key（空串表示未启用鉴权时的公共池）
    owner: String,
    state: TaskState,
    created: Instant,
}

pub struct TaskStore {
    tasks: Mutex<HashMap<String, Task>>,
}

// 任务对外可见的三种状态
pub enum TaskView {
    Processing,
    Ready(Arc<SolveOutcome>),
    Failed(String, String),
    // 不存在 / 过期 / 不属于当前 key
    NotFound,
}

impl TaskStore {
    pub fn new() -> Self {
        Self {
            tasks: Mutex::new(HashMap::new()),
        }
    }

    // 提交一个任务：立刻登记为 Processing，起后台线程跑 solve，返回 taskId。
    pub fn submit(
        self: &Arc<Self>,
        service: Arc<SolverPool>,
        job: SolveJob,
        owner: String,
    ) -> String {
        let task_id = new_task_id();
        {
            let mut tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
            purge_expired(&mut tasks);
            tasks.insert(
                task_id.clone(),
                Task {
                    owner: owner.clone(),
                    state: TaskState::Processing,
                    created: Instant::now(),
                },
            );
        }

        // 展示用的字段，在把 job 移进线程前先取出来
        let url = job.url.clone();
        let sitekey = job.sitekey.first().cloned().unwrap_or_default();
        let start_ts = crate::tui::now_hms();

        let store = Arc::clone(self);
        let id = task_id.clone();
        std::thread::spawn(move || {
            let outcome = service.solve(job);
            let mut tasks = store.tasks.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(task) = tasks.get_mut(&id) {
                task.state = match outcome {
                    Ok(value) => {
                        let token = value
                            .token
                            .clone()
                            .or_else(|| value.tokens.as_ref().and_then(|t| t.first().cloned()))
                            .or_else(|| value.cf_clearance.clone())
                            .unwrap_or_default();
                        crate::tui::log_done(&start_ts, &url, &sitekey, value.elapsed_ms, &token);
                        TaskState::Ready(Arc::new(value))
                    }
                    Err(SolveError::TooManyRequests) => {
                        crate::tui::log_fail(&start_ts, &url, &sitekey, "too many requests");
                        TaskState::Failed(
                            "ERROR_NO_SLOT_AVAILABLE".to_string(),
                            "no free slot before queue timeout".to_string(),
                        )
                    }
                    Err(SolveError::ProxyUnavailable(msg)) => {
                        crate::tui::log_fail(&start_ts, &url, &sitekey, &msg);
                        TaskState::Failed("ERROR_PROXY_UNREACHABLE".to_string(), msg)
                    }
                    Err(SolveError::Internal(err)) => {
                        crate::tui::log_fail(&start_ts, &url, &sitekey, &err);
                        TaskState::Failed("ERROR_CAPTCHA_UNSOLVABLE".to_string(), err)
                    }
                };
            }
        });

        task_id
    }

    // 查任务；owner 必须匹配（未启用鉴权时 owner 为空串，全部可见）
    pub fn view(&self, task_id: &str, owner: &str) -> TaskView {
        let mut tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
        purge_expired(&mut tasks);
        match tasks.get(task_id) {
            Some(task) if task.owner == owner => match &task.state {
                TaskState::Processing => TaskView::Processing,
                TaskState::Ready(outcome) => TaskView::Ready(Arc::clone(outcome)),
                TaskState::Failed(code, msg) => TaskView::Failed(code.clone(), msg.clone()),
            },
            _ => TaskView::NotFound,
        }
    }
}

fn purge_expired(tasks: &mut HashMap<String, Task>) {
    let now = Instant::now();
    tasks.retain(|_, task| now.duration_since(task.created) < TASK_TTL);
}

// 32 位十六进制：时间戳 + 进程内自增 + 一点熵，够用且不引依赖
fn new_task_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{:016x}{:016x}", nanos, seq)
}

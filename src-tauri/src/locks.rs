use crate::error::{AppError, AppResult};
use std::collections::HashSet;
use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
pub struct TaskLocks {
    active: Arc<Mutex<HashSet<String>>>,
}

pub struct LockGuard {
    key: String,
    active: Arc<Mutex<HashSet<String>>>,
}

impl Drop for LockGuard {
    fn drop(&mut self) {
        if let Ok(mut set) = self.active.lock() {
            set.remove(&self.key);
        }
    }
}

impl TaskLocks {
    pub fn acquire(&self, project_id: &str, environment_id: &str) -> AppResult<LockGuard> {
        let key = format!("{project_id}:{environment_id}");
        let mut set = self
            .active
            .lock()
            .map_err(|_| AppError::Locked("任务锁内部状态异常".into()))?;
        if set.contains(&key) {
            return Err(AppError::Locked(
                "当前项目与环境已有正在执行中的构建、部署或回滚任务，请等待其完成".into(),
            ));
        }
        set.insert(key.clone());
        Ok(LockGuard {
            key,
            active: Arc::clone(&self.active),
        })
    }

    pub fn is_project_busy(&self, project_id: &str) -> bool {
        let prefix = format!("{project_id}:");
        self.active
            .lock()
            .map(|set| set.iter().any(|k| k.starts_with(&prefix)))
            .unwrap_or(true)
    }
}

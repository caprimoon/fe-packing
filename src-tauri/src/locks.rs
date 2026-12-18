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

const GLOBAL_LOCK_KEY: &str = "__global__";

impl TaskLocks {
    /// Global exclusive lock (used for cross-project maintenance such as migrating the worktrees directory).
    pub fn acquire_global(&self) -> AppResult<LockGuard> {
        let mut set = self
            .active
            .lock()
            .map_err(|_| AppError::Locked("任务锁内部状态异常".into()))?;
        if !set.is_empty() {
            return Err(AppError::Locked(
                "当前有构建、部署或回滚任务正在执行，请等待全部任务完成后再切换或迁移 Worktree 目录".into(),
            ));
        }
        set.insert(GLOBAL_LOCK_KEY.to_string());
        Ok(LockGuard {
            key: GLOBAL_LOCK_KEY.to_string(),
            active: Arc::clone(&self.active),
        })
    }

    /// Environment-level lock (used for deploy / rollback where each environment targets its own remote directory).
    /// Also refuses if a project-wide build lock is currently active for the same project.
    pub fn acquire(&self, project_id: &str, environment_id: &str) -> AppResult<LockGuard> {
        let project_key = format!("project:{project_id}");
        let env_key = format!("{project_id}:{environment_id}");
        let mut set = self
            .active
            .lock()
            .map_err(|_| AppError::Locked("任务锁内部状态异常".into()))?;
        if set.contains(GLOBAL_LOCK_KEY) {
            return Err(AppError::Locked(
                "正在迁移 Worktree 目录，请等待迁移完成后再执行任务".into(),
            ));
        }
        if set.contains(&project_key) || set.contains(&env_key) {
            return Err(AppError::Locked(
                "当前项目或环境已有正在执行中的构建、部署或回滚任务，请等待其完成".into(),
            ));
        }
        set.insert(env_key.clone());
        Ok(LockGuard {
            key: env_key,
            active: Arc::clone(&self.active),
        })
    }

    /// Project-level exclusive lock (used for isolated worktree builds so concurrent builds
    /// for different environments of the same project cannot overwrite each other's shared worktree).
    pub fn acquire_project(&self, project_id: &str) -> AppResult<LockGuard> {
        let project_key = format!("project:{project_id}");
        let env_prefix = format!("{project_id}:");
        let mut set = self
            .active
            .lock()
            .map_err(|_| AppError::Locked("任务锁内部状态异常".into()))?;
        if set.contains(GLOBAL_LOCK_KEY) {
            return Err(AppError::Locked(
                "正在迁移 Worktree 目录，请等待迁移完成后再启动构建".into(),
            ));
        }
        if set.contains(&project_key) || set.iter().any(|k| k.starts_with(&env_prefix)) {
            return Err(AppError::Locked(
                "当前项目已有正在执行中的构建或发布任务（共享隔离构建工作树），请等待当前任务完成后再启动".into(),
            ));
        }
        set.insert(project_key.clone());
        Ok(LockGuard {
            key: project_key,
            active: Arc::clone(&self.active),
        })
    }

    pub fn is_project_busy(&self, project_id: &str) -> bool {
        let project_key = format!("project:{project_id}");
        let env_prefix = format!("{project_id}:");
        self.active
            .lock()
            .map(|set| {
                set.contains(GLOBAL_LOCK_KEY)
                    || set.contains(&project_key)
                    || set.iter().any(|k| k.starts_with(&env_prefix))
            })
            .unwrap_or(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_lock_blocks_concurrent_builds_across_environments() {
        let locks = TaskLocks::default();
        let g1 = locks.acquire_project("proj-1").unwrap();
        assert!(locks.is_project_busy("proj-1"));
        assert!(locks.acquire_project("proj-1").is_err());
        assert!(locks.acquire("proj-1", "env-2").is_err());
        assert!(locks.acquire_global().is_err());
        assert!(locks.acquire_project("proj-2").is_ok());
        drop(g1);
        assert!(!locks.is_project_busy("proj-1"));
        assert!(locks.acquire("proj-1", "env-1").is_ok());

        let gg = locks.acquire_global().unwrap();
        assert!(locks.is_project_busy("proj-1"));
        assert!(locks.acquire_project("proj-1").is_err());
        assert!(locks.acquire("proj-1", "env-1").is_err());
        drop(gg);
        assert!(!locks.is_project_busy("proj-1"));
    }
}

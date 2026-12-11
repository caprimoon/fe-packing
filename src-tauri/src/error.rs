use serde::Serialize;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum AppError {
    #[error("校验失败: {0}")]
    Validation(String),
    #[error("数据库错误: {0}")]
    Database(#[from] rusqlite::Error),
    #[error("IO 错误: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON 序列化错误: {0}")]
    Json(#[from] serde_json::Error),
    #[error("加解密错误: {0}")]
    Crypto(String),
    #[error("Git 操作失败: {0}")]
    Git(String),
    #[error("构建失败: {0}")]
    Build(String),
    #[error("SSH / 部署失败: {0}")]
    Deploy(String),
    #[error("任务冲突: {0}")]
    Locked(String),
    #[error("资源不存在: {0}")]
    NotFound(String),
}

impl Serialize for AppError {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(&self.to_string())
    }
}

pub type AppResult<T> = Result<T, AppError>;
